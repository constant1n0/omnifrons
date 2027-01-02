// A model of how the Agent panel draws a transcript, for the VP-S15 tests
// only: the state trims to the last 2,000 entries one entry at a time, and
// each update is drawn once, in the order React was seen to draw one with
// the real panel: the trimmed line's text changed (or the line inserted),
// then the drawn entries it trimmed removed, then the new entries added. It
// gives the record the arm script would keep (`parseRecord`'s shape) and
// the list the page shows at the end. Platform-neutral; no product code.

import { classifyItem } from './vp-s15-transcript.mjs';

const MAX = 2000;

/**
 * `all`, every entry in run order (list item children), drawn in updates
 * of `sizes` entries each (summing to `all.length`); `trimmedLine(count,
 * drops)` the trimmed line's children. Returns `{ record, raw, shown }`:
 * the parsed record, the raw one as the page would return it, and the
 * items shown at the end, the trimmed line first when anything was
 * trimmed.
 */
export function drawInUpdates(all, sizes, trimmedLine) {
  if (sizes.reduce((sum, size) => sum + size, 0) !== all.length) throw new Error('the updates must draw every entry');
  const added = [];
  const ops = [];
  const placeOf = new Map();
  let kept = [];
  let next = 0;
  let count = 0;
  let drops = 0;
  const addOp = (op) => {
    const last = ops.at(-1);
    if (op[0] === 'A' && last?.[0] === 'A') last[1] += op[1];
    else if (op[0] === 'R' && last?.[0] === 'R') last[1].push(...op[1]);
    else ops.push(op);
  };
  for (const size of sizes) {
    const fresh = Array.from({ length: size }, (_, at) => next + at);
    next += size;
    const total = [...kept, ...fresh];
    const overflow = Math.max(0, total.length - MAX);
    const trimmed = total.slice(0, overflow);
    kept = total.slice(overflow);
    const before = { count, drops };
    count += overflow;
    drops += trimmed.reduce((sum, at) => sum + (classifyItem(all[at]).drops ?? 0), 0);
    if (overflow > 0) {
      if (before.count === 0) {
        added.push(trimmedLine(count, drops));
        addOp(['A', 1]);
      } else {
        addOp(['C', trimmedLine(before.count, before.drops)[0][1]]);
      }
      const removed = trimmed.filter((at) => placeOf.has(at)).map((at) => placeOf.get(at));
      if (removed.length > 0) addOp(['R', removed]);
    }
    const keptNow = new Set(kept);
    for (const at of fresh.filter((entry) => keptNow.has(entry))) {
      placeOf.set(at, added.length);
      added.push(all[at]);
      addOp(['A', 1]);
    }
  }
  const copy = ops.map((op) => (op[0] === 'R' ? ['R', [...op[1]]] : [...op]));
  const record = { added, ops: copy, removed: copy.reduce((sum, op) => sum + (op[0] === 'R' ? op[1].length : 0), 0), replaced: false, overflow: false };
  const raw = { added: added.map((p) => ({ a: 0, p })), ops: copy, replaced: false, overflow: false };
  const shown = [...(count > 0 ? [trimmedLine(count, drops)] : []), ...kept.map((at) => all[at])];
  return { record, raw, shown };
}

/** Sizes for the prompt alone, then the rest in updates of `batch` entries. */
export function promptThen(all, batch) {
  const sizes = [1];
  for (let left = all.length - 1; left > 0; left -= batch) sizes.push(Math.min(batch, left));
  return sizes;
}
