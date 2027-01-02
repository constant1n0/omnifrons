// The VP-S15 transcript, read and accounted for (the judges of the legs
// are in `vp-s15-observations.mjs`, which re-exports these): one list item
// as an entry, a page reading or a copy of the page's text in its exact
// shape, a record of every entry the page drew, and the accounting of a
// run's entries, place by place.
//
// Where a supervisor drop lands, from the product's code: a text frame the
// full channel refused is counted and announced as `dropped_before` on the
// next frame that gets through, whichever stream it is, or on the final
// `State` frame (crates/omnifrons-supervisor/src/output_capture.rs
// `try_send`, `next_frame`); the shell maps each raw frame, in order, to
// the wire frames it makes and puts that count on the first of them
// (src-tauri/src/ipc/commands.rs `adapter_wire_frames`, `AdapterWireSequencer::state`);
// the panel shows each wire frame as one entry, the count as that entry's
// degraded marker (renderer/src/AgentPanel.tsx `frameTranscriptEntry`).
// So a marker counts exactly the frames lost between the entry before it
// and its own, of either stream: a stream's numbers p and n shown at frames
// i < j leave n - p - 1 frames lost, announced by the markers on frames
// i + 1 to j and nowhere else. Entries no longer on screen keep only their
// count (the trimmed line, AgentPanel.tsx `appendTranscriptEntry`; the
// recovery line, src-tauri/src/kept_run.rs `Run::keep`): what they were,
// and where their drops were, is not said.
//
// Not every entry reaches the page. The panel trims its transcript in its
// state, one entry at a time (`appendTranscriptEntry`, through
// `updateTranscript`), and React draws the state once per update, however
// many frames came in before it (React batches the state updates of every
// frame delivered before its render). An update that brings more than the
// 2,000 entries kept trims the first of its own new entries before they
// are drawn: no node is ever made for them, and the trimmed line only
// counts them. In one update React first changes the trimmed line's text
// (or inserts it), then removes the trimmed entries that were drawn, then
// adds the new ones (seen with the real panel), so the entries an update
// never drew lie right before the first entry it adds, and they number
// what the trimmed line grew by less the entries it removed.
//
// Every reading has one exact shape; anything else is unread. A reading
// may prove; a contradiction needs two independent fresh readings that show
// it at the same place, and no later fresh reading of that place without it
// (`confirmSightings`).

export const MAX_SHOWN = 2000;
/** The kept run's bound (src-tauri/src/kept_run.rs `MAX_KEPT_FRAMES`). */
export const MAX_KEPT = 2000;

const UUID = '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}';
const NUMBER = '(0|[1-9][0-9]{0,15})';
export const NONCE_RE = new RegExp(`^${UUID}$`, 'u');

export const isPlainObject = (value) => typeof value === 'object' && value !== null && !Array.isArray(value) && Object.getPrototypeOf(value) === Object.prototype;
export const isString = (value) => typeof value === 'string';
export const isCount = (value) => Number.isSafeInteger(value) && value >= 0;
export const sameJson = (a, b) => JSON.stringify(a) === JSON.stringify(b);

const LIST_ATTRS = [['aria-label', 'Agent transcript']];

function isPart(part) {
  if (!Array.isArray(part)) return false;
  if (part[0] === '#text') return part.length === 2 && isString(part[1]);
  return part.length === 4 && isString(part[0]) && isString(part[1]) && isCount(part[2]) && isCount(part[3]);
}

/**
 * A page reading of the exact shape `READ_SCRIPT` returns for the read
 * `token` it was given (a reading carrying another token is an old answer,
 * and unread), with one transcript list carrying only its label and nothing
 * in it but items; the controls as read (`start`, `stop` are booleans or
 * `null`, `badge` a string or `null`). Anything else is `null`.
 */
export function parseReading(raw, token) {
  if (!isPlainObject(raw) || raw.complete !== true || raw.lists !== 1 || !isPlainObject(raw.list)) return null;
  if (!isString(token) || token === '' || raw.token !== token) return null;
  if (!(raw.page === null || isString(raw.page)) || !(raw.nonce === null || isString(raw.nonce)) || typeof raw.timeOrigin !== 'number' || !Number.isFinite(raw.timeOrigin)) return null;
  for (const key of ['start', 'stop']) if (!(raw[key] === null || typeof raw[key] === 'boolean')) return null;
  if (!(raw.badge === null || isString(raw.badge))) return null;
  const { attrs, stray, items } = raw.list;
  if (!sameJson(attrs, LIST_ATTRS) || !Array.isArray(stray) || stray.length > 0 || !Array.isArray(items)) return null;
  for (const item of items) {
    if (!isPlainObject(item) || item.a !== 0 || !Array.isArray(item.p) || !item.p.every(isPart)) return null;
  }
  return { page: raw.page, nonce: raw.nonce, token: raw.token, timeOrigin: raw.timeOrigin, start: raw.start, stop: raw.stop, badge: raw.badge, items: items.map((item) => item.p) };
}

// -- One transcript entry. --

const DROP_RE = /^([1-9][0-9]{0,15}) frames dropped before this entry — degraded, restart to replay$/u;
const REPORTED = ', and they had reported ([1-9][0-9]{0,15}) (frame|frames) dropped before them';
const TRIMMED_RE = new RegExp(`^showing the last ${MAX_SHOWN} entries; ([1-9][0-9]{0,15}) earlier entries are not shown(?:${REPORTED})?$`, 'u');
const RECOVERY_RE = new RegExp(`^Omnifrons recovered ${NUMBER} (entry|entries) of this run after the window restarted(?:; ([1-9][0-9]{0,15}) older (entry is|entries are) no longer kept(?:${REPORTED})?)?\\.$`, 'u');
const OUT_RE = new RegExp(`^vp-s15 run=(${UUID}) out=${NUMBER}$`, 'u');
const ERR_RE = new RegExp(`^vp-s15 run=(${UUID}) err=${NUMBER}$`, 'u');
/** The product's own plain lines (AgentPanel.tsx): the harness log's name, the run-end summaries, a publication's state. */
const SHELL_LINES = [
  /^harness log: \S+$/u,
  /^candidates: \d+ total, \d+ candidate, \d+ escape, \d+ linked, \d+ attributed, \d+ unattributed, \d+ unreadable, \d+ unmatched proposals$/u,
  /^scan: \d+ scanned, \d+ findings, \d+ ignored, \d+ excluded, \d+ unreadable( — .+)?$/u,
  /^publication [0-9a-f]{8}: \S+$/u,
];

const plural = (count, word, one, many) => (count === 1 ? word === one : word === many);
const isSpan = (part) => part[0] === 'span' && part[2] === 0 && part[3] === 0;
const isMark = (part) => part[0] === 'mark' && part[2] === 0 && part[3] === 0;

/** A plain line's kind: terminal, a numbered line (with its stream, nonce and number), a shell line, a diagnostic of the shell, or text nothing here names. */
function plainKind(text) {
  const terminal = /^state: (\S.*)$/u.exec(text);
  if (terminal !== null) return { kind: 'terminal', token: terminal[1] };
  const diagnostic = /^diagnostic: ([\s\S]*)$/u.exec(text);
  if (diagnostic !== null) {
    const err = ERR_RE.exec(diagnostic[1]);
    if (err !== null) return { kind: 'numbered', stream: 'err', nonce: err[1], n: Number(err[2]) };
    return diagnostic[1].startsWith('vp-s15 ') ? { kind: 'text', text } : { kind: 'shell', text };
  }
  const out = OUT_RE.exec(text);
  if (out !== null) return { kind: 'numbered', stream: 'out', nonce: out[1], n: Number(out[2]) };
  if (SHELL_LINES.some((pattern) => pattern.test(text))) return { kind: 'shell', text };
  return { kind: 'text', text };
}

/**
 * One list item's children as an entry: `prompt` (`you: ` and its text),
 * `trimmed` (`count`, `drops`), `recovery` (`replayed`, `evictedFrames`,
 * `evictedDrops`), `terminal` (`token`), `numbered` (`stream`, `nonce`,
 * `n`), `shell` (a line or diagnostic of the product), `text` (a plain
 * line nothing here names, with `truncated` when the product marked it so),
 * or `other` for any other shape. Each but the markers carries `drops`, the
 * count of the degraded marker before it (0 without one).
 */
export function classifyItem(parts) {
  if (!Array.isArray(parts) || !parts.every(isPart)) return { kind: 'other' };
  if (parts.length === 1 && isMark(parts[0])) {
    const trimmed = TRIMMED_RE.exec(parts[0][1]);
    if (trimmed !== null) {
      const drops = trimmed[2] === undefined ? 0 : Number(trimmed[2]);
      if (drops > 0 && !plural(drops, trimmed[3], 'frame', 'frames')) return { kind: 'other' };
      return { kind: 'trimmed', count: Number(trimmed[1]), drops };
    }
    const recovery = RECOVERY_RE.exec(parts[0][1]);
    if (recovery !== null) {
      const [replayed, evictedFrames, evictedDrops] = [Number(recovery[1]), recovery[3] === undefined ? 0 : Number(recovery[3]), recovery[5] === undefined ? 0 : Number(recovery[5])];
      if (!plural(replayed, recovery[2], 'entry', 'entries')) return { kind: 'other' };
      if (evictedFrames > 0 && !plural(evictedFrames, recovery[4], 'entry is', 'entries are')) return { kind: 'other' };
      if (evictedDrops > 0 && !plural(evictedDrops, recovery[6], 'frame', 'frames')) return { kind: 'other' };
      return { kind: 'recovery', replayed, evictedFrames, evictedDrops };
    }
    return { kind: 'other' };
  }
  if (parts.length === 2 && sameJson(parts[0], ['#text', 'you: ']) && isSpan(parts[1])) return { kind: 'prompt', text: parts[1][1], drops: 0 };
  let drops = 0;
  let rest = parts;
  if (rest.length >= 2 && isMark(rest[0])) {
    const marker = DROP_RE.exec(rest[0][1]);
    if (marker === null) return { kind: 'other' };
    drops = Number(marker[1]);
    rest = rest.slice(1);
  }
  if (rest.length === 1 && isSpan(rest[0])) return { ...plainKind(rest[0][1]), drops, truncated: false };
  if (rest.length === 2 && isSpan(rest[0]) && isSpan(rest[1]) && rest[1][1] === ' (truncated)') return { kind: 'text', text: rest[0][1], drops, truncated: true };
  return { kind: 'other' };
}

// -- A copy of the page's text. --

const DROP_PREFIX_RE = /^([1-9][0-9]{0,15} frames dropped before this entry — degraded, restart to replay)(.+)$/u;

/** One copied line as the children READ_SCRIPT would have read, as far as text can tell. */
function textParts(line) {
  if (TRIMMED_RE.test(line) || RECOVERY_RE.test(line)) return [['mark', line, 0, 0]];
  const marked = DROP_PREFIX_RE.exec(line);
  return marked === null ? [['span', line, 0, 0]] : [['mark', marked[1], 0, 0], ['span', marked[2], 0, 0]];
}

/**
 * The page's text as a real select-all and copy put it on the clipboard,
 * read as a transcript of the launch whose prompt was `prompt`: the one
 * line `you: <prompt>`, then each following line that is an entry of a
 * known shape, up to the first that is not (the next section, or a blank
 * line); the badge is the nearest `State: ` line above the prompt, the
 * Agent panel's own. `marker` is the text the scenario put on the clipboard
 * right before the copy: a clipboard that still holds it, or holds it
 * among the copy, was not replaced by this copy, and is unread. A
 * reading-like object whose page, time origin and buttons are `null` (text
 * cannot show them), or `null`. Text cannot tell a mark from a span, so a
 * message written exactly like a product line would be read as one; the
 * fixture writes none.
 */
export function parseTextReading(text, { prompt, marker = null }) {
  if (!isString(text) || !isString(prompt)) return null;
  if (marker !== null && (!isString(marker) || marker === '' || text.includes(marker))) return null;
  const lines = text.replace(/\r\n?/gu, '\n').split('\n').map((line) => line.replace(/[ \t]+$/u, ''));
  const at = lines.map((line, index) => (line === `you: ${prompt}` ? index : -1)).filter((index) => index >= 0);
  if (at.length !== 1) return null;
  const badges = lines.slice(0, at[0]).map((line) => /^State: (\S.*)$/u.exec(line)).filter((match) => match !== null);
  const items = [[['#text', 'you: '], ['span', prompt, 0, 0]]];
  for (const line of lines.slice(at[0] + 1)) {
    const parts = textParts(line);
    if (['other', 'text', 'prompt', 'trimmed'].includes(classifyItem(parts).kind)) break;
    items.push(parts);
  }
  return { page: null, nonce: null, token: marker, timeOrigin: null, start: null, stop: null, badge: badges.length > 0 ? badges[badges.length - 1][1] : null, items, via: 'text' };
}

// -- The record of every entry the page drew. --

/** One step of the record, in the order the page made it: items added (`['A', n]`), items removed by their places in `added` (`['R', [at, ...]]`), the trimmed line's text changed from `old` (`['C', old]`), or any other change in the list (`['X']`). */
function isOp(op) {
  if (!Array.isArray(op)) return false;
  if (op[0] === 'A') return op.length === 2 && Number.isSafeInteger(op[1]) && op[1] >= 1;
  if (op[0] === 'R') return op.length === 2 && Array.isArray(op[1]) && op[1].length >= 1 && op[1].every((at) => Number.isSafeInteger(at) && at >= -1);
  if (op[0] === 'C') return op.length === 2 && isString(op[1]);
  return op.length === 1 && op[0] === 'X';
}

/**
 * The record the arm script keeps (`ARM_SCRIPT` in vp-s15-observations.mjs):
 * each list item the page added to the transcript, as READ_SCRIPT reads it,
 * in the order added; the steps (`ops`, see `isOp`) in the order made, so
 * each update of the trimmed line is pinned between the removals and
 * additions around it; how many items were removed; whether the list
 * itself was replaced and whether the record overflowed. `null` for any
 * other shape.
 */
export function parseRecord(raw) {
  if (!isPlainObject(raw) || !Array.isArray(raw.added) || !Array.isArray(raw.ops) || typeof raw.replaced !== 'boolean' || typeof raw.overflow !== 'boolean') return null;
  if (!raw.added.every((item) => isPlainObject(item) && item.a === 0 && Array.isArray(item.p) && item.p.every(isPart))) return null;
  if (!raw.ops.every(isOp)) return null;
  const removed = raw.ops.reduce((sum, op) => sum + (op[0] === 'R' ? op[1].length : 0), 0);
  return { added: raw.added.map((item) => item.p), ops: raw.ops, removed, replaced: raw.replaced, overflow: raw.overflow };
}

/** The trimmed line's count and drops from its text, or `null`. */
function trimmedOf(text) {
  const entry = classifyItem([['mark', text, 0, 0]]);
  return entry.kind === 'trimmed' ? entry : null;
}

/**
 * The updates of the trimmed line, from the record's steps: its insertion,
 * then each change of its text, each with the items the same update
 * removed and the place in `added` where the update's own additions
 * begin. `null` when the steps are not in the order one update makes
 * (the line changed, then removals, then additions): a removal the
 * trimmed line did not announce first, a change before the line exists,
 * or any other change in the list.
 */
function trimUpdates(record, lineAt) {
  const updates = [];
  let added = 0;
  // 'none' before the trimmed line, 'removing' right after an update of
  // it, 'adding' once the update's additions began.
  let phase = 'none';
  for (const op of record.ops) {
    if (op[0] === 'X') return null;
    if (op[0] === 'A') {
      const holdsLine = lineAt >= added && lineAt < added + op[1];
      if (holdsLine) updates.push({ at: lineAt + 1, old: null, removed: [] });
      phase = holdsLine && lineAt === added + op[1] - 1 ? 'removing' : phase === 'none' && !holdsLine ? 'none' : 'adding';
      added += op[1];
    } else if (op[0] === 'R') {
      if (phase !== 'removing') return null;
      updates.at(-1).removed.push(...op[1]);
    } else if (op[0] === 'C') {
      // A change before the line exists has no update before it: its text is unread below.
      updates.push({ at: added, old: op[1], removed: [] });
      phase = 'removing';
    }
  }
  return added === record.added.length ? updates : null;
}

/**
 * The whole run as the page drew it, from the record and a reading taken
 * after the run ended on the same page: a reading-like object holding
 * every entry ever drawn (the trimmed line aside), in order, and
 * `undrawn`, the stretches of entries an update trimmed before drawing
 * them (`{ before, count, drops }`: right before `items[before]`, how many,
 * and the drops they had reported). Each update of the trimmed line is
 * closed alone: it grew by the drawn entries the same update removed (the
 * oldest drawn, in order) and by `count` more, and its drops by theirs and
 * by `drops` more; neither remainder may be negative, nor drops come with
 * no entry. `null` when the record cannot stand for the run: overflowed,
 * list replaced, more than one trimmed line, steps out of one update's
 * order, an update that does not close, or the reading's entries not
 * exactly the last ones drawn.
 */
export function wholeRun(record, reading) {
  if (record === null || reading === null || record.overflow || record.replaced || !Array.isArray(record.ops)) return null;
  const kinds = record.added.map(classifyItem);
  const lines = kinds.flatMap((entry, at) => (entry.kind === 'trimmed' ? [at] : []));
  if (lines.length > 1) return null;
  const lineAt = lines.length === 1 ? lines[0] : -1;
  const shownLineAt = reading.items.findIndex((parts) => classifyItem(parts).kind === 'trimmed');
  if ((lineAt < 0) !== (shownLineAt < 0)) return null;
  // The line's text after its last update is the one the reading shows.
  const lastText = shownLineAt < 0 ? null : reading.items[shownLineAt][0][1];
  const updates = trimUpdates(record, lineAt);
  if (updates === null) return null;
  const drawnAt = kinds.flatMap((_, at) => (at === lineAt ? [] : [at]));
  let next = 0;
  let previous = { count: 0, drops: 0 };
  const undrawn = [];
  for (const [k, update] of updates.entries()) {
    const now = trimmedOf(k + 1 < updates.length ? updates[k + 1].old : lastText);
    if (now === null) return null;
    if (!update.removed.every((at, j) => at === drawnAt[next + j])) return null;
    const removedDrops = update.removed.reduce((sum, at) => sum + (kinds[at].drops ?? 0), 0);
    next += update.removed.length;
    const count = now.count - previous.count - update.removed.length;
    const drops = now.drops - previous.drops - removedDrops;
    if (count < 0 || drops < 0 || (count === 0 && drops > 0)) return null;
    if (count > 0) undrawn.push({ before: update.at - (lineAt >= 0 && lineAt < update.at ? 1 : 0), count, drops });
    previous = now;
  }
  const drawn = record.added.filter((_, at) => at !== lineAt);
  const shown = reading.items.filter((parts) => classifyItem(parts).kind !== 'trimmed');
  if (drawn.length - next !== shown.length || !sameJson(drawn.slice(next), shown)) return null;
  return { ...reading, items: drawn, undrawn, via: 'record' };
}

// -- The accounting of one reading. --

/**
 * Whether every gap can be explained by markers in its own place: a
 * bipartite flow from the gaps (each with the frames it lost) to the
 * markers (each with the drops it announced, plus one for an entry nothing
 * names, which could stand for a lost frame) that cover them. Returns the
 * unexplained gaps.
 */
function explain(gaps, capacities) {
  const markers = [...capacities.entries()].filter(([, capacity]) => capacity > 0).map(([pos, capacity]) => ({ pos, capacity }));
  const index = new Map(markers.map((marker, at) => [marker.pos, at]));
  const reach = gaps.map((gap) => markers.filter((marker) => (gap.closedStart ? marker.pos >= gap.from : marker.pos > gap.from) && marker.pos <= gap.to).map((marker) => index.get(marker.pos)));
  const flowGap = gaps.map(() => 0);
  const flowEdge = gaps.map((gap, g) => new Map(reach[g].map((m) => [m, 0])));
  const used = markers.map(() => 0);
  // Augmenting paths, breadth first: gap -> marker (forward), marker -> gap (back along a used edge).
  for (;;) {
    const fromGap = gaps.map(() => null);
    const fromMarker = markers.map(() => null);
    const queue = [];
    gaps.forEach((gap, g) => {
      if (flowGap[g] < gap.lost) {
        fromGap[g] = -1;
        queue.push(['g', g]);
      }
    });
    let end = null;
    while (queue.length > 0 && end === null) {
      const [type, at] = queue.shift();
      if (type === 'g') {
        for (const m of reach[at]) {
          if (fromMarker[m] !== null) continue;
          fromMarker[m] = at;
          if (used[m] < markers[m].capacity) {
            end = m;
            break;
          }
          queue.push(['m', m]);
        }
      } else {
        gaps.forEach((gap, g) => {
          if (fromGap[g] === null && (flowEdge[g].get(at) ?? 0) > 0) {
            fromGap[g] = at;
            queue.push(['g', g]);
          }
        });
      }
    }
    if (end === null) break;
    // One frame along the path.
    let m = end;
    used[m] += 1;
    for (;;) {
      const g = fromMarker[m];
      flowEdge[g].set(m, flowEdge[g].get(m) + 1);
      const back = fromGap[g];
      if (back === -1) {
        flowGap[g] += 1;
        break;
      }
      flowEdge[g].set(back, flowEdge[g].get(back) - 1);
      m = back;
    }
  }
  return { unexplained: gaps.filter((gap, g) => flowGap[g] < gap.lost) };
}

/**
 * One reading's transcript (from `parseReading`, `parseTextReading` or
 * `wholeRun`) accounted for against the launch whose prompt was `prompt`
 * and carried `nonce`, and, when given, `written` (`{ out, err }`, what
 * the fixture's account says it wrote).
 *
 * `read` when every entry has a known shape, the trimmed line (if any)
 * comes first, there is at most one recovery line, one prompt, and the
 * prompt is the first entry exactly when nothing was trimmed, and it is
 * this launch's (with the prompt trimmed, every numbered entry must carry
 * the nonce and there must be one). The frames are the entries but the
 * prompt and the markers' own lines; `hidden` when some of the run's
 * frames are not among them (trimmed or evicted), `openingShown` when
 * nothing is hidden and the first frame is the run's opening (a shell
 * line, or the first of the entries never drawn at the head of the run).
 * A whole run (`wholeRun`) carries its never-drawn stretches: each is a
 * frame position holding `count` entries and `drops` drops, accounted for
 * by number in its own place (a jump across it may be explained by it, no
 * other), the run's opening being the first entry of one at the head;
 * `undrawn` sums them. `violations` lists each place that contradicts, `{ kind, stream,
 * n }`: `foreign` (another nonce), `repeated`, `reordered` (below one shown
 * before in its stream, or after the terminal entry), and `gap` (lost
 * frames that no marker in their own place can explain, `n` being the
 * number that follows them, or the count written for a stream's tail, and
 * `after` the number before them, -1 at a stream's head).
 * With `written`, `deficit` when fewer are accounted for in total than
 * written (only once the run's end is its last frame), and `accounted`
 * when nothing is hidden, the opening is shown, the run ended, no place
 * contradicts, no entry is unnamed, every marker is used by its own place,
 * and no number passes what was written. `closedByNumber` when the run
 * ended, no place contradicts, no entry is unnamed, no number passes what
 * was written and the totals are equal, whatever is hidden: what the
 * trimmed and recovery lines stand for is then accounted for by number.
 */
export function account(reading, { prompt, nonce, written = null } = {}) {
  const none = { read: false, violations: [], foreign: false, repeated: false, reordered: false, unmarkedJump: false, deficit: false, closedByNumber: false, accounted: false };
  if (reading === null || !Array.isArray(reading?.items) || !isString(nonce) || !NONCE_RE.test(nonce)) return none;
  const entries = reading.items.map(classifyItem);
  if (entries.some((entry) => entry.kind === 'other')) return none;
  const undrawn = Array.isArray(reading.undrawn) ? reading.undrawn : [];
  if (!undrawn.every((stretch) => isPlainObject(stretch) && Number.isSafeInteger(stretch.before) && stretch.before >= 0 && stretch.before <= entries.length && Number.isSafeInteger(stretch.count) && stretch.count >= 1 && isCount(stretch.drops))) return none;
  // Each stretch in its place, the later ones first so the earlier places hold.
  for (const stretch of [...undrawn].sort((a, b) => b.before - a.before)) entries.splice(stretch.before, 0, { kind: 'undrawn', count: stretch.count, drops: stretch.drops });
  const trimmedAt = entries.map((entry, index) => (entry.kind === 'trimmed' ? index : -1)).filter((index) => index >= 0);
  if (trimmedAt.length > 1 || (trimmedAt.length === 1 && trimmedAt[0] !== 0)) return none;
  const trimmed = trimmedAt.length === 1 ? entries[0] : { count: 0, drops: 0 };
  const shown = trimmedAt.length === 1 ? entries.slice(1) : entries;
  const recoveries = shown.filter((entry) => entry.kind === 'recovery');
  const prompts = shown.map((entry, index) => (entry.kind === 'prompt' ? index : -1)).filter((index) => index >= 0);
  if (recoveries.length > 1 || prompts.length > 1) return none;
  if (trimmed.count === 0 ? !(prompts.length === 1 && prompts[0] === 0) : prompts.length !== 0) return none;
  const numbered = shown.filter((entry) => entry.kind === 'numbered');
  const launched = prompts.length === 1 ? shown[0].text === prompt : numbered.length > 0 && numbered.every((entry) => entry.nonce === nonce);
  if (!launched) return none;
  const recovery = recoveries[0] ?? { replayed: 0, evictedFrames: 0, evictedDrops: 0 };
  const frames = shown.filter((entry) => entry.kind !== 'prompt' && entry.kind !== 'recovery');
  const hidden = trimmed.count > 0 || recovery.evictedFrames > 0;
  // The opening is the run's first frame: shown, or the first of a stretch never drawn at the head.
  const openingInStretch = frames[0]?.kind === 'undrawn';
  const result = { ...none, read: true, shown: shown.length, frames, hidden, openingShown: !hidden && (frames[0]?.kind === 'shell' || openingInStretch), undrawn: { stretches: undrawn.length, entries: 0, drops: 0 }, trimmed: trimmed.count, trimmedDrops: trimmed.drops, recovered: recoveries.length === 1, recovery, numbered: { out: 0, err: 0 }, max: { out: -1, err: -1 }, drops: 0, texts: 0, terminals: [] };
  const violate = (kind, stream, n) => result.violations.push({ kind, stream, n });
  // The numbers of each stream, in frame order, with their frame positions.
  const sequence = { out: [], err: [] };
  const seen = { out: new Set(), err: new Set() };
  const capacities = new Map();
  let endedAt = -1;
  frames.forEach((entry, pos) => {
    if (entry.kind === 'undrawn') {
      result.undrawn.entries += entry.count;
      result.undrawn.drops += entry.drops;
      capacities.set(pos, entry.count - (pos === 0 ? 1 : 0) + entry.drops);
      return;
    }
    result.drops += entry.drops ?? 0;
    capacities.set(pos, (entry.drops ?? 0) + (entry.kind === 'text' ? 1 : 0));
    if (entry.kind === 'terminal') {
      result.terminals.push(entry.token);
      endedAt = pos;
    }
    if (entry.kind === 'text') result.texts += 1;
    if (entry.kind !== 'numbered') return;
    const { stream, n } = entry;
    if (entry.nonce !== nonce) {
      result.foreign = true;
      violate('foreign', stream, n);
      return;
    }
    if (endedAt >= 0) {
      result.reordered = true;
      violate('reordered', stream, n);
    }
    const last = sequence[stream].at(-1);
    if (seen[stream].has(n)) {
      result.repeated = true;
      violate('repeated', stream, n);
    } else if (last !== undefined && n < last.n) {
      result.reordered = true;
      violate('reordered', stream, n);
    } else {
      sequence[stream].push({ n, pos });
    }
    seen[stream].add(n);
    result.max[stream] = Math.max(result.max[stream], n);
    result.numbered[stream] += 1;
  });
  // The recovery line of an ended run comes after its terminal entry, and
  // is no frame: the end is the last frame.
  result.ended = endedAt >= 0 && endedAt === frames.length - 1;
  const recoveryAt = shown.findIndex((entry) => entry.kind === 'recovery');
  result.beforeRecovery = recoveryAt < 0 ? 0 : shown.slice(0, recoveryAt).filter((entry) => entry.kind !== 'prompt').length;
  // The gaps, each in its own place.
  const tails = written !== null && isCount(written?.out) && isCount(written?.err) && result.ended;
  const gaps = [];
  for (const stream of ['out', 'err']) {
    const shownNumbers = sequence[stream];
    if (shownNumbers.length === 0) {
      if (!hidden && tails && written[stream] > 0) gaps.push({ stream, n: written[stream], after: -1, lost: written[stream], from: 0, to: frames.length - 1, closedStart: true });
      continue;
    }
    if (!hidden && shownNumbers[0].n > 0) gaps.push({ stream, n: shownNumbers[0].n, after: -1, lost: shownNumbers[0].n, from: 0, to: shownNumbers[0].pos, closedStart: true });
    for (let at = 1; at < shownNumbers.length; at += 1) {
      const lost = shownNumbers[at].n - shownNumbers[at - 1].n - 1;
      if (lost > 0) gaps.push({ stream, n: shownNumbers[at].n, after: shownNumbers[at - 1].n, lost, from: shownNumbers[at - 1].pos, to: shownNumbers[at].pos, closedStart: false });
    }
    const last = shownNumbers.at(-1);
    if (tails && written[stream] - 1 > last.n) gaps.push({ stream, n: written[stream], after: last.n, lost: written[stream] - 1 - last.n, from: last.pos, to: frames.length - 1, closedStart: false });
  }
  const explained = explain(gaps, capacities);
  for (const gap of explained.unexplained) result.violations.push({ kind: 'gap', stream: gap.stream, n: gap.n, after: gap.after });
  result.unmarkedJump = explained.unexplained.length > 0;
  if (written === null || !isCount(written?.out) || !isCount(written?.err)) return result;
  // The totals: the entries known hidden are the prompt, first of the
  // transcript, once anything was trimmed, and the opening frame (frame 0)
  // once evicted, or trimmed right after the prompt.
  const knownHidden = (trimmed.count >= 1 ? 1 : 0) + (recovery.evictedFrames >= 1 || trimmed.count >= 2 ? 1 : 0);
  const hiddenFrames = trimmed.count + recovery.evictedFrames - knownHidden;
  const undrawnFrames = result.undrawn.entries - (openingInStretch ? 1 : 0) + result.undrawn.drops;
  const accountedFor = result.numbered.out + result.numbered.err + result.drops + hiddenFrames + trimmed.drops + recovery.evictedDrops + undrawnFrames;
  const total = written.out + written.err;
  result.equation = { written: total, accountedFor, texts: result.texts };
  result.deficit = result.ended && accountedFor + result.texts < total;
  const beyond = result.max.out >= written.out || result.max.err >= written.err;
  // With every gap explained in its place and the totals equal, every
  // marker was used by its own place.
  result.closedByNumber = result.ended && !beyond && result.violations.length === 0 && result.texts === 0 && accountedFor === total;
  result.accounted = result.openingShown && result.closedByNumber;
  return result;
}

/**
 * The contradictions several fresh readings of one run confirm: a place
 * (kind, stream, number, and for a gap the number before it) counts when two readings show it and no later
 * reading that reaches that place (shows a number at or past it in that
 * stream, or, for a stream's tail, the run's end) shows it gone; and an
 * open total (`deficit`) when two readings show the same one. Readings in
 * the order taken; an unread one takes no part. Returns the confirmed
 * kinds and the ones seen only once (`single`), which decide nothing.
 */
export function confirmSightings(accountings) {
  const kinds = ['foreign', 'gap', 'repeated', 'reordered'];
  const read = accountings.filter((accounting) => accounting?.read === true);
  const reaches = (accounting, violation) => (violation.kind === 'gap' && accounting.max[violation.stream] < violation.n ? accounting.ended : accounting.max[violation.stream] >= violation.n);
  const confirmed = Object.fromEntries(kinds.map((kind) => [kind, false]));
  const single = Object.fromEntries(kinds.map((kind) => [kind, false]));
  const keys = new Map();
  read.forEach((accounting, at) => {
    for (const violation of accounting.violations) {
      const key = `${violation.kind}:${violation.stream}:${violation.after ?? ''}:${violation.n}`;
      if (!keys.has(key)) keys.set(key, { violation, seen: new Set() });
      keys.get(key).seen.add(at);
    }
  });
  for (const { violation, seen } of keys.values()) {
    const first = Math.min(...seen);
    const disproved = read.some((accounting, at) => at > first && !seen.has(at) && reaches(accounting, violation));
    if (seen.size >= 2 && !disproved) confirmed[violation.kind] = true;
    else single[violation.kind] = true;
  }
  const deficits = read.filter((accounting) => accounting.deficit);
  if (deficits.length >= 2 && deficits.every((accounting) => sameJson(accounting.equation, deficits[0].equation))) confirmed.gap = true;
  else if (deficits.length > 0) single.gap = true;
  for (const kind of kinds) if (confirmed[kind]) single[kind] = false;
  return { ...confirmed, single };
}
