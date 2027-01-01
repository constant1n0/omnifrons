import { useMemo, useState } from 'react'

import './RichText.css'
import { stripControlCharacters } from './controlCharacters'
import type { RichBlock, RichDocument, RichInline, RichTarget } from './ipc/harness'
import { PlainTextLine } from './PlainTextLine'

/**
 * The deepest a node may sit, and the most nodes a document may hold:
 * `omnifrons_domain::rich_text`'s `MAX_NESTING` and `MAX_NODES`, counted
 * the same way (a top-level block at depth 1; a list item one level below
 * its list, a table row below its table, a cell below its row). The core
 * never sends more; a payload that does was not made by the core.
 */
const MAX_NESTING = 32
const MAX_NODES = 20_000

/** The node budget one check of a document spends. */
interface Budget {
  nodes: number
}

/** Count one node at `depth`; `false` past either bound, before anything descends. */
function enter(depth: number, budget: Budget): boolean {
  if (depth > MAX_NESTING) return false
  budget.nodes += 1
  return budget.nodes <= MAX_NODES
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

/**
 * Whether `value` is a document this component can paint whole: every
 * block, inline and target of a kind it knows, every field it reads of
 * the type it expects, and within the core's bounds. Fields it does not
 * read are never looked at, so a forged one changes nothing.
 */
function isRichDocument(value: unknown): value is RichDocument {
  return isRecord(value) && isBlocks(value.blocks, 1, { nodes: 0 })
}

/** `text` with its control characters stripped, newlines included. */
function clean(text: string): string {
  return stripControlCharacters(text)
}

/** `text` with its control characters stripped, newlines kept: code, inline or in a block, and front matter. */
function cleanKeepingNewlines(text: string): string {
  return text.split('\n').map(stripControlCharacters).join('\n')
}

/** The text a reader sees for `inlines`, as one string. */
function visibleText(inlines: RichInline[]): string {
  return inlines
    .map((inline) => {
      switch (inline.kind) {
        case 'text':
          return clean(inline.text)
        case 'code':
          return cleanKeepingNewlines(inline.text)
        case 'emphasis':
        case 'strong':
        case 'link':
          return visibleText(inline.children)
        case 'soft-break':
        case 'hard-break':
          return ' '
        case 'image':
          return clean(inline.alt)
      }
    })
    .join('')
}

/** The address `target` keeps, cleaned; `null` for a removed one. */
function targetAddress(target: RichTarget): string | null {
  return target.kind === 'removed' ? null : clean(target.address)
}

/** What follows a target's own text in parentheses: its address, insecure mark or removal. */
function targetNote(target: RichTarget, label: string): string | null {
  const address = targetAddress(target)
  if (address === null) return 'address removed'
  const insecure = target.kind === 'http'
  if (address === label) return insecure ? 'not secure' : null
  return insecure ? `${address}, not secure` : address
}

function LinkView({ inline }: { inline: Extract<RichInline, { kind: 'link' }> }) {
  const label = visibleText(inline.children)
  const note = targetNote(inline.target, label)
  return (
    <span className="rich-link">
      <Inlines inlines={inline.children} />
      {note !== null && <span className="rich-link-address">{`${label === '' ? '' : ' '}(${note})`}</span>}
    </span>
  )
}

function ImageView({ inline }: { inline: Extract<RichInline, { kind: 'image' }> }) {
  const alt = clean(inline.alt)
  const note = targetNote(inline.target, '') ?? ''
  return <span className="rich-image">{`image, not loaded: ${alt === '' ? 'no description' : alt} (${note})`}</span>
}

function InlineView({ inline }: { inline: RichInline }) {
  switch (inline.kind) {
    case 'text':
      return <>{clean(inline.text)}</>
    case 'code':
      // Inline code, or one raw HTML tag as written: its lines and
      // indentation stay (`white-space: pre-wrap`, RichText.css).
      return <code className="rich-inline-code">{cleanKeepingNewlines(inline.text)}</code>
    case 'emphasis':
      return (
        <em>
          <Inlines inlines={inline.children} />
        </em>
      )
    case 'strong':
      return (
        <strong>
          <Inlines inlines={inline.children} />
        </strong>
      )
    case 'soft-break':
      return <>{' '}</>
    case 'hard-break':
      return <br />
    case 'link':
      return <LinkView inline={inline} />
    case 'image':
      return <ImageView inline={inline} />
  }
}

function Inlines({ inlines }: { inlines: RichInline[] }) {
  return (
    <>
      {inlines.map((inline, index) => (
        // An index key is sound here: the tree is immutable wire data, never reordered or edited.
        <InlineView key={index} inline={inline} />
      ))}
    </>
  )
}

function Blocks({ blocks }: { blocks: RichBlock[] }) {
  return (
    <>
      {blocks.map((block, index) => (
        <BlockView key={index} block={block} />
      ))}
    </>
  )
}

function Cells({ cells, header }: { cells: RichInline[][]; header: boolean }) {
  return (
    <tr>
      {cells.map((cell, index) =>
        header ? (
          <th key={index} scope="col">
            <Inlines inlines={cell} />
          </th>
        ) : (
          <td key={index}>
            <Inlines inlines={cell} />
          </td>
        ),
      )}
    </tr>
  )
}

function BlockView({ block }: { block: RichBlock }) {
  switch (block.kind) {
    case 'heading':
      // The panel's own outline runs from h1 (the app) to h4 (its deepest
      // section), so content headings start below it: level 1 at h5, every
      // deeper level at h6.
      return block.level === 1 ? (
        <h5 className="rich-heading">
          <Inlines inlines={block.inlines} />
        </h5>
      ) : (
        <h6 className="rich-heading">
          <Inlines inlines={block.inlines} />
        </h6>
      )
    case 'paragraph':
      return (
        <p>
          <Inlines inlines={block.inlines} />
        </p>
      )
    case 'list': {
      const { start } = block
      if (start === null) {
        return (
          <ul className="rich-list">
            {block.items.map((item, index) => (
              <li key={index}>
                <Blocks blocks={item} />
              </li>
            ))}
          </ul>
        )
      }
      // The number is text, not a list attribute: nothing the content
      // sends becomes an attribute. The role is explicit because WebKit
      // stops exposing a list whose own markers are hidden.
      return (
        <ol className="rich-list-ordered" role="list">
          {block.items.map((item, index) => (
            <li key={index}>
              <span className="rich-list-number">{`${start + index}. `}</span>
              <Blocks blocks={item} />
            </li>
          ))}
        </ol>
      )
    }
    case 'block-quote':
      return (
        <blockquote className="rich-quote">
          <Blocks blocks={block.blocks} />
        </blockquote>
      )
    case 'code-block':
      return (
        <div className="rich-code-block">
          {block.language !== null && <p className="rich-code-info">{`code: ${clean(block.language)}`}</p>}
          <pre className="rich-code">
            <code>{cleanKeepingNewlines(block.text)}</code>
          </pre>
        </div>
      )
    case 'table':
      // Column alignment is not painted: it would take a style from the
      // content, and it carries no text.
      return (
        <div className="rich-table-scroll">
          <table>
            {block.header.length > 0 && (
              <thead>
                <Cells cells={block.header} header />
              </thead>
            )}
            <tbody>
              {block.rows.map((row, index) => (
                <Cells key={index} cells={row} header={false} />
              ))}
            </tbody>
          </table>
        </div>
      )
    case 'rule':
      return <hr />
    case 'front-matter':
      return (
        <div className="rich-front-matter">
          <p className="rich-front-matter-label">front matter</p>
          <pre className="rich-code">
            <code>{cleanKeepingNewlines(block.text)}</code>
          </pre>
        </div>
      )
  }
}

/** Whether painting `inlines` would show a reader anything. */
function inlinesShow(inlines: RichInline[]): boolean {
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
function isUnformatted(text: string, rich: RichDocument): boolean {
  const [block, ...others] = rich.blocks
  if (others.length > 0 || block?.kind !== 'paragraph') return false
  const parts = block.inlines.map((inline) => (inline.kind === 'text' ? inline.text : null))
  return !parts.includes(null) && parts.join('') === text
}

function RichText({ document }: { document: RichDocument }) {
  return (
    <div className="rich-text">
      <Blocks blocks={document.blocks} />
    </div>
  )
}

interface RichMessageProps {
  /** The message's original text, exactly as the agent sent it. */
  text: string
  /** The tree the core sanitized from `text` -- wire data, checked before it is painted. */
  rich: RichDocument
}

/**
 * One agent message the core sanitized (ADR-0002 remediation RM-1;
 * RCS-001-R1, R2, R3, R7, R9, R18), painted as React elements and nothing
 * else: no HTML sink, no anchor, no image element, no frame and no form,
 * and no attribute whose value the content chose. Every string is stripped
 * of control characters again here, as defence in depth; code, inline or
 * in a block, and front matter keep their newlines.
 *
 * A link shows its text and then its full address as text, marked `not
 * secure` for `http` and `address removed` when the core removed it; an
 * image is a placeholder naming its alt text and address, and nothing is
 * fetched. Raw HTML reaches the screen only as code, as written: the core
 * made an HTML block a code block of language `html` and each inline tag,
 * comment or similar an inline code, so nothing of it is interpreted and
 * nothing of it is missing.
 *
 * The **Original text** toggle shows the message's original text instead,
 * exactly as a message without `rich` renders (Markdown hides link titles
 * and unused definitions; RCS-001-R18 keeps the plain-text fallback). The
 * choice belongs to this entry alone and lives as long as it does.
 *
 * A payload this component cannot paint whole -- an unknown kind, a field
 * of the wrong type, or a tree past the core's bounds -- falls back to the
 * original text as plain text: never a crash, never a blank. So does a
 * message with no formatting at all, which has nothing to switch between,
 * and one whose tree would show nothing.
 */
export function RichMessage({ text, rich }: RichMessageProps) {
  const formatted = useMemo(() => isRichDocument(rich) && blocksShow(rich.blocks) && !isUnformatted(text, rich), [text, rich])
  const [original, setOriginal] = useState(false)
  if (!formatted) return <PlainTextLine text={text} />
  return (
    <div className="rich-message">
      <button
        type="button"
        className="rich-original-toggle"
        aria-pressed={original}
        onClick={() => {
          setOriginal((shown) => !shown)
        }}
      >
        Original text
      </button>
      {original ? <PlainTextLine text={text} /> : <RichText document={rich} />}
    </div>
  )
}

export default RichMessage
