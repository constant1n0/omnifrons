import { useMemo, useState } from 'react'

import './RichText.css'
import type { RichBlock, RichDocument, RichInline } from './ipc/harness'
import { PlainTextLine } from './PlainTextLine'
import {
  clean,
  cleanKeepingNewlines,
  inlinesShow,
  linkNote,
  linkShows,
  richNodeCount,
  targetNote,
  type LinkInline,
} from './richTextTree'

function LinkView({ inline }: { inline: LinkInline }) {
  if (!linkShows(inline)) return null
  const note = linkNote(inline)
  const labelShows = inlinesShow(inline.children)
  return (
    <span className="rich-link">
      <Inlines inlines={inline.children} />
      {note !== null && <span className="rich-link-address">{`${labelShows ? ' ' : ''}(${note})`}</span>}
    </span>
  )
}

function ImageView({ inline }: { inline: Extract<RichInline, { kind: 'image' }> }) {
  const alt = clean(inline.alt)
  const note = targetNote(inline.target, null) ?? ''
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
 * message over {@link MAX_MESSAGE_NODES} nodes (S11), a message with no
 * formatting at all, which has nothing to switch between, and one whose
 * tree would show nothing -- a link with neither a visible label nor an
 * address shows nothing.
 */
export function RichMessage({ text, rich }: RichMessageProps) {
  const formatted = useMemo(() => richNodeCount(text, rich) > 0, [text, rich])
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
