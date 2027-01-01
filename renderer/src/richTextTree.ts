import { stripControlCharacters } from './controlCharacters'
import type { RichBlock, RichDocument, RichInline, RichTarget } from './ipc/harness'

// What a message's sanitized tree holds and shows, apart from how
// `RichText.tsx` paints it: the check every payload passes first, its node
// count, and the words a link or image adds to its text.

/**
 * The deepest a node may sit, and the most nodes a document may hold:
 * `omnifrons_domain::rich_text`'s `MAX_NESTING` and `MAX_NODES`, counted
 * the same way (a top-level block at depth 1; a list item one level below
 * its list, a table row below its table, a cell below its row). The core
 * never sends more; a payload that does was not made by the core.
 */
const MAX_NESTING = 32
const MAX_NODES = 20_000

/**
 * The most nodes one message may hold and still be painted as rich text
 * (S11): one over it is shown as plain text, as before RM-1. Below the
 * core's own `MAX_NODES`, so the check stops well before that bound.
 */
const MAX_MESSAGE_NODES = 5_000

/** The node budget one check of a document spends. */
interface Budget {
  nodes: number
}

/** Count one node at `depth`; `false` past either bound, before anything descends. */
function enter(depth: number, budget: Budget): boolean {
  if (depth > MAX_NESTING) return false
  budget.nodes += 1
  return budget.nodes <= Math.min(MAX_NODES, MAX_MESSAGE_NODES)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isString(value: unknown): value is string {
  return typeof value === 'string'
}

/** Whether `value` is an array whose every element passes `check`, a hole counting as `undefined`. */
function isArrayOf(value: unknown, check: (element: unknown) => boolean): boolean {
  if (!Array.isArray(value)) return false
  // Not `every`, which skips holes and would leave one to the painting.
  for (let index = 0; index < value.length; index += 1) {
    if (!check(value[index])) return false
  }
  return true
}

function isTarget(value: unknown): boolean {
  if (!isRecord(value)) return false
  switch (value.kind) {
    case 'https':
    case 'http':
    case 'mailto':
    case 'relative':
      return isString(value.address)
    case 'removed':
      return true
    default:
      return false
  }
}

function isInlines(value: unknown, depth: number, budget: Budget): boolean {
  return isArrayOf(value, (inline) => isInline(inline, depth, budget))
}

function isInline(value: unknown, depth: number, budget: Budget): boolean {
  if (!enter(depth, budget) || !isRecord(value)) return false
  switch (value.kind) {
    case 'text':
    case 'code':
      return isString(value.text)
    case 'emphasis':
    case 'strong':
      return isInlines(value.children, depth + 1, budget)
    case 'soft-break':
    case 'hard-break':
      return true
    case 'link':
      return isTarget(value.target) && isInlines(value.children, depth + 1, budget)
    case 'image':
      return isString(value.alt) && isTarget(value.target)
    default:
      return false
  }
}

function isBlocks(value: unknown, depth: number, budget: Budget): boolean {
  return isArrayOf(value, (block) => isBlock(block, depth, budget))
}

/** A table row at `depth`: its cells one level below it, their inlines one below that. */
function isRow(value: unknown, depth: number, budget: Budget): boolean {
  return (
    enter(depth, budget) &&
    isArrayOf(value, (cell) => enter(depth + 1, budget) && isInlines(cell, depth + 2, budget))
  )
}

function isBlock(value: unknown, depth: number, budget: Budget): boolean {
  if (!enter(depth, budget) || !isRecord(value)) return false
  switch (value.kind) {
    case 'heading':
      return (
        Number.isInteger(value.level) &&
        (value.level as number) >= 1 &&
        (value.level as number) <= 6 &&
        isInlines(value.inlines, depth + 1, budget)
      )
    case 'paragraph':
      return isInlines(value.inlines, depth + 1, budget)
    case 'list':
      return (
        (value.start === null || (Number.isSafeInteger(value.start) && (value.start as number) >= 0)) &&
        isArrayOf(value.items, (item) => enter(depth + 1, budget) && isBlocks(item, depth + 2, budget))
      )
    case 'block-quote':
      return isBlocks(value.blocks, depth + 1, budget)
    case 'code-block':
      return (value.language === null || isString(value.language)) && isString(value.text)
    case 'table':
      return (
        isArrayOf(value.alignments, (alignment) =>
          ['none', 'left', 'center', 'right'].includes(alignment as string),
        ) &&
        isRow(value.header, depth + 1, budget) &&
        isArrayOf(value.rows, (row) => isRow(row, depth + 1, budget))
      )
    case 'rule':
      return true
    case 'front-matter':
      return isString(value.text)
    default:
      return false
  }
}


/** `text` with its control characters stripped, newlines included. */
export function clean(text: string): string {
  return stripControlCharacters(text)
}

/** `text` with its control characters stripped, newlines kept: code, inline or in a block, and front matter. */
export function cleanKeepingNewlines(text: string): string {
  return text.split('\n').map(stripControlCharacters).join('\n')
}

/** The address `target` keeps, cleaned; `null` for a removed one. */
function targetAddress(target: RichTarget): string | null {
  return target.kind === 'removed' ? null : clean(target.address)
}

/**
 * What follows a target's own text in parentheses: its address, insecure
 * mark or removal; `null` for an address that is empty once cleaned, which
 * has nothing to show.
 */
export function targetNote(target: RichTarget, label: string | null): string | null {
  const address = targetAddress(target)
  if (address === null) return 'address removed'
  if (address.trim() === '') return null
  const insecure = target.kind === 'http'
  if (address === label) return insecure ? 'not secure' : null
  return insecure ? `${address}, not secure` : address
}

export type LinkInline = Extract<RichInline, { kind: 'link' }>

/** The note a link's address adds after its label, or `null` when it adds none. */
export function linkNote({ children, target }: LinkInline): string | null {
  // The address may go unrepeated only when the label is that address as
  // one plain text, as in an autolink. Any other label, one holding an
  // image above all, could look like the address without being it.
  const [only] = children
  const label = children.length === 1 && only.kind === 'text' ? clean(only.text) : null
  return targetNote(target, label)
}

/**
 * Whether painting the link would show a reader anything: a visible label,
 * or an address ("address removed" included). One with neither is painted
 * as nothing at all (S11).
 */
export function linkShows(inline: LinkInline): boolean {
  return inlinesShow(inline.children) || linkNote(inline) !== null
}

/** Whether painting `inlines` would show a reader anything. */
export function inlinesShow(inlines: RichInline[]): boolean {
  return inlines.some((inline) => {
    switch (inline.kind) {
      case 'text':
        return clean(inline.text).trim() !== ''
      case 'code':
        return cleanKeepingNewlines(inline.text).trim() !== ''
      case 'emphasis':
      case 'strong':
        return inlinesShow(inline.children)
      case 'soft-break':
      case 'hard-break':
        return false
      case 'link':
        return linkShows(inline)
      case 'image':
        return true
    }
  })
}

/**
 * Whether painting `blocks` would show a reader anything. Markdown can
 * hold nothing visible while its text does -- a link definition alone --
 * and a message must never look empty when it is not.
 */
function blocksShow(blocks: RichBlock[]): boolean {
  return blocks.some((block) => {
    switch (block.kind) {
      case 'heading':
      case 'paragraph':
        return inlinesShow(block.inlines)
      case 'list':
        return block.items.some(blocksShow)
      case 'block-quote':
        return blocksShow(block.blocks)
      case 'code-block':
        return block.language !== null || cleanKeepingNewlines(block.text).trim() !== ''
      case 'table':
        return [block.header, ...block.rows].some((row) => row.some(inlinesShow))
      case 'rule':
        return true
      case 'front-matter':
        return cleanKeepingNewlines(block.text).trim() !== ''
    }
  })
}

/**
 * Whether `rich` is `text` and nothing else: one paragraph of plain text
 * equal to it. There is nothing to format and nothing Markdown hid, so
 * the message needs neither the tree nor a way back from it.
 */
function isUnformatted(text: string, blocks: RichBlock[]): boolean {
  const [block, ...others] = blocks
  if (others.length > 0 || block?.kind !== 'paragraph') return false
  const parts = block.inlines.map((inline) => (inline.kind === 'text' ? inline.text : null))
  return !parts.includes(null) && parts.join('') === text
}

/**
 * The count {@link richNodeCount} gave each tree it was asked about, with
 * the text it was asked with: a transcript entry is immutable, so its tree
 * is checked and counted once, however often the transcript renders.
 */
const NODE_COUNTS = new WeakMap<object, { text: string; nodes: number }>()

/**
 * The nodes `rich` holds when {@link RichMessage} would paint it as rich
 * text -- counted as the core counts them -- and `0` when it would show
 * the original text instead: a payload it cannot paint whole, one over
 * {@link MAX_MESSAGE_NODES}, one that would show nothing, or one with no
 * formatting at all. Computed once per tree (S11). The
 * transcript's budget reads it too.
 */
export function richNodeCount(text: string, rich: RichDocument): number {
  if (!isRecord(rich)) return 0
  const known = NODE_COUNTS.get(rich)
  if (known !== undefined && known.text === text) return known.nodes
  // Whether the document is one this component can paint whole: every
  // block, inline and target of a kind it knows, every field it reads of
  // the type it expects, and within the bounds. Fields it does not read
  // are never looked at, so a forged one changes nothing. `blocks` is
  // read once, so a tree is looked at once.
  const blocks: unknown = rich.blocks
  const budget: Budget = { nodes: 0 }
  const paintable = isBlocks(blocks, 1, budget) && blocksShow(blocks as RichBlock[]) && !isUnformatted(text, blocks as RichBlock[])
  const nodes = paintable ? budget.nodes : 0
  NODE_COUNTS.set(rich, { text, nodes })
  return nodes
}
