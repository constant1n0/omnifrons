import { fireEvent, render, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { RichBlock, RichDocument, RichInline, RichTarget } from './ipc/harness'
import { PlainTextLine } from './PlainTextLine'
import { RichMessage } from './RichText'
import { richNodeCount } from './richTextTree'

// The component's own source, as text: "no HTML sink" is a property of
// where the code is written, so the guard reads the file.
import RICH_TEXT_COMPONENT from './RichText.tsx?raw'
import RICH_TEXT_TREE from './richTextTree.ts?raw'

// RM-1 (S5, S6, S8; RCS-001-R1, R2, R3, R7, R9, R18): the tree the core
// sanitized from an agent's Markdown, painted as React elements only.

const ESC = '\u001b'
const RLO = '\u202e'

function text(value: string): RichInline {
  return { kind: 'text', text: value }
}

function paragraph(...inlines: RichInline[]): RichBlock {
  return { kind: 'paragraph', inlines }
}

function doc(blocks: RichBlock[]): RichDocument {
  return { blocks }
}

function code(value: string): RichInline {
  return { kind: 'code', text: value }
}

function link(label: string, target: RichTarget): RichInline {
  return { kind: 'link', children: [text(label)], target }
}

/** Renders one message carrying `rich` (typed loosely so a forged payload fits) and returns its container. */
function renderMessage(rich: unknown, original = 'the original text'): HTMLElement {
  const { container } = render(<RichMessage text={original} rich={rich as RichDocument} />)
  return container
}

/** Elements a message must never contain, whatever its content. */
const FORBIDDEN_ELEMENTS = 'a, img, iframe, script, style, form, object, embed, link, meta, base, svg, math, input, textarea'

/** No forbidden element, and no attribute a content string could have chosen. */
function expectInert(container: HTMLElement): void {
  expect(container.querySelectorAll(FORBIDDEN_ELEMENTS)).toHaveLength(0)
  for (const element of Array.from(container.querySelectorAll('*'))) {
    for (const name of ['href', 'src', 'srcset', 'style', 'id', 'start', 'action', 'formaction', 'srcdoc']) {
      expect(element.hasAttribute(name), `${element.tagName} carries ${name}`).toBe(false)
    }
    for (const attribute of Array.from(element.attributes)) {
      expect(attribute.name.startsWith('on'), `${element.tagName} carries ${attribute.name}`).toBe(false)
    }
    const className = element.getAttribute('class')
    if (className !== null) expect(className).toMatch(/^rich-[a-z-]+$/)
  }
}

describe('RichMessage blocks', () => {
  it('paints a paragraph with text, emphasis, strong and inline code as their own elements', () => {
    const container = renderMessage(
      doc([
        paragraph(
          text('plain '),
          { kind: 'emphasis', children: [text('em')] },
          text(' '),
          { kind: 'strong', children: [text('strong')] },
          text(' '),
          { kind: 'code', text: 'x()' },
        ),
      ]),
    )
    expect(container.querySelector('p')?.textContent).toBe('plain em strong x()')
    expect(container.querySelector('em')?.textContent).toBe('em')
    expect(container.querySelector('strong')?.textContent).toBe('strong')
    expect(container.querySelector('code')?.textContent).toBe('x()')
    expectInert(container)
  })

  it('places every content heading below the panel outline: level 1 at h5, levels 2 to 6 at h6', () => {
    const levels = [1, 2, 3, 4, 5, 6]
    const container = renderMessage(
      doc(levels.map((level) => ({ kind: 'heading', level, inlines: [text(`level ${level}`)] }))),
    )
    expect(container.querySelectorAll('h1, h2, h3, h4')).toHaveLength(0)
    expect(Array.from(container.querySelectorAll('h5')).map((h) => h.textContent)).toEqual(['level 1'])
    expect(Array.from(container.querySelectorAll('h6')).map((h) => h.textContent)).toEqual([
      'level 2',
      'level 3',
      'level 4',
      'level 5',
      'level 6',
    ])
  })

  it('keeps the list role of an ordered list, whose own numbering is hidden', () => {
    const container = renderMessage(doc([{ kind: 'list', start: 3, items: [[paragraph(text('three'))]] }]))
    expect(container.querySelector('ol')?.getAttribute('role')).toBe('list')
    expectInert(container)
  })

  it('paints an unordered list as ul and an ordered one as ol numbered as text from its start, with no start attribute', () => {
    const container = renderMessage(
      doc([
        { kind: 'list', start: null, items: [[paragraph(text('a'))], [paragraph(text('b'))]] },
        { kind: 'list', start: 3, items: [[paragraph(text('c'))], [paragraph(text('d'))]] },
      ]),
    )
    expect(Array.from(container.querySelectorAll('ul > li')).map((li) => li.textContent)).toEqual(['a', 'b'])
    expect(Array.from(container.querySelectorAll('ol > li')).map((li) => li.textContent)).toEqual(['3. c', '4. d'])
    expectInert(container)
  })

  it('paints a block quote as blockquote and a rule as hr', () => {
    const container = renderMessage(doc([{ kind: 'block-quote', blocks: [paragraph(text('quoted'))] }, { kind: 'rule' }]))
    expect(container.querySelector('blockquote')?.textContent).toBe('quoted')
    expect(container.querySelectorAll('hr')).toHaveLength(1)
  })

  it('shows a code block language as text, never as a class, and keeps the code newlines while stripping controls', () => {
    const container = renderMessage(
      doc([{ kind: 'code-block', language: `rust${ESC} no_run`, text: `fn a() {}${ESC}\n\tfn b() {}${RLO}\n` }]),
    )
    const code = container.querySelector('pre code')
    expect(code?.textContent).toBe('fn a() {}\n\tfn b() {}\n')
    expect(container.textContent).toContain('rust no_run')
    expect(container.innerHTML).not.toMatch(/class="[^"]*(rust|language)/)
    expectInert(container)
  })

  it('shows front matter as data, labelled, newlines kept', () => {
    const container = renderMessage(doc([{ kind: 'front-matter', text: `title: x${ESC}\ntags: [a]\n` }]))
    expect(container.querySelector('pre')?.textContent).toBe('title: x\ntags: [a]\n')
    expect(container.textContent).toContain('front matter')
  })

  it('paints a table with header cells in a scrollable wrapper, keeping a body row wider than the header', () => {
    const container = renderMessage(
      doc([
        {
          kind: 'table',
          alignments: ['left', 'right'],
          header: [[text('h1')], [text('h2')]],
          rows: [[[text('1')], [text('2')], [text('extra')]]],
        },
      ]),
    )
    const table = container.querySelector('.rich-table-scroll > table')
    expect(table).not.toBeNull()
    expect(Array.from(table!.querySelectorAll('thead th')).map((th) => th.textContent)).toEqual(['h1', 'h2'])
    expect(Array.from(table!.querySelectorAll('tbody td')).map((td) => td.textContent)).toEqual(['1', '2', 'extra'])
    expectInert(container)
  })

  it('turns a soft break into a space and keeps a hard break as br', () => {
    const container = renderMessage(doc([paragraph(text('a'), { kind: 'soft-break' }, text('b'), { kind: 'hard-break' }, text('c'))]))
    expect(container.querySelector('p')?.textContent).toBe('a bc')
    expect(container.querySelectorAll('p br')).toHaveLength(1)
  })
})

describe('RichMessage links and images', () => {
  it('shows a link as its text then its full address, never an anchor', () => {
    const container = renderMessage(doc([paragraph(link('docs', { kind: 'https', address: 'https://a.example/x?y=1#z' }))]))
    expect(container.querySelector('p')?.textContent).toBe('docs (https://a.example/x?y=1#z)')
    expectInert(container)
  })

  it('shows the address once when the visible text already equals it', () => {
    const container = renderMessage(doc([paragraph(link('https://a.example/', { kind: 'https', address: 'https://a.example/' }))]))
    expect(container.querySelector('p')?.textContent).toBe('https://a.example/')
  })

  it.each([
    [
      'an image whose alt text completes the address',
      [text('https://docs.example'), { kind: 'image', alt: '.evil.example', target: { kind: 'relative', address: 'x' } }],
      'https://docs.example.evil.example',
      'https://docs.exampleimage, not loaded: .evil.example (x) (https://docs.example.evil.example)',
    ],
    [
      'a label split over emphasis and code',
      [text('https://'), { kind: 'strong', children: [text('a.example')] }, { kind: 'code', text: '/b' }],
      'https://a.example/b',
      'https://a.example/b (https://a.example/b)',
    ],
    [
      'a nested link',
      [{ kind: 'link', children: [text('https://a.example')], target: { kind: 'removed' } }],
      'https://a.example',
      'https://a.example (address removed) (https://a.example)',
    ],
    ['a soft break', [text('https://a.example/a'), { kind: 'soft-break' }, text('b')], 'https://a.example/a b', 'https://a.example/a b (https://a.example/a b)'],
  ] as [string, RichInline[], string, string][])('always shows the full address of a label that is not it alone: %s', (_case, children, address, shown) => {
    const container = renderMessage(doc([paragraph({ kind: 'link', children, target: { kind: 'https', address } })]))
    expect(container.querySelector('p')?.textContent).toBe(shown)
    expectInert(container)
  })

  it('marks an http link not secure, with or without its own text', () => {
    const container = renderMessage(
      doc([
        paragraph(link('site', { kind: 'http', address: 'http://b.example/' })),
        paragraph(link('http://b.example/', { kind: 'http', address: 'http://b.example/' })),
      ]),
    )
    const lines = Array.from(container.querySelectorAll('p')).map((p) => p.textContent)
    expect(lines).toEqual(['site (http://b.example/, not secure)', 'http://b.example/ (not secure)'])
  })

  it('says "address removed" for a removed target, which carries no address to show', () => {
    const container = renderMessage(
      doc([
        paragraph(link('click me', { kind: 'removed' })),
        paragraph({ kind: 'link', children: [], target: { kind: 'removed' } }),
      ]),
    )
    const lines = Array.from(container.querySelectorAll('p')).map((p) => p.textContent)
    expect(lines).toEqual(['click me (address removed)', '(address removed)'])
    expectInert(container)
  })

  it('shows nothing for a link with neither a visible label nor an address, and keeps one that has either', () => {
    const empty: RichInline = { kind: 'link', children: [], target: { kind: 'relative', address: '' } }
    const blank: RichInline = { kind: 'link', children: [text(' '), { kind: 'soft-break' }], target: { kind: 'https', address: `${ESC} ` } }
    const container = renderMessage(
      doc([
        paragraph(text('before'), empty, blank, text('after')),
        paragraph({ kind: 'link', children: [text('label only')], target: { kind: 'relative', address: '' } }),
        paragraph({ kind: 'link', children: [], target: { kind: 'relative', address: 'docs/a.md' } }),
        paragraph({ kind: 'link', children: [], target: { kind: 'removed' } }),
      ]),
    )
    const lines = Array.from(container.querySelectorAll('p')).map((p) => p.textContent)
    expect(lines).toEqual(['beforeafter', 'label only', '(docs/a.md)', '(address removed)'])
    expect(container.querySelectorAll('.rich-link')).toHaveLength(3)
    expectInert(container)
  })

  it('falls back to the original text for a message made only of links that show nothing', () => {
    const original = '[]() [ ]( )'
    const container = renderMessage(
      doc([
        paragraph(
          { kind: 'link', children: [], target: { kind: 'relative', address: '' } },
          text(' '),
          { kind: 'link', children: [text(' ')], target: { kind: 'relative', address: '' } },
        ),
      ]),
      original,
    )
    expect(container.textContent).toBe(original)
    expect(container.querySelector('button')).toBeNull()
    expect(container.querySelector('.rich-text')).toBeNull()
  })

  it('shows mailto and relative addresses as text too', () => {
    const container = renderMessage(
      doc([
        paragraph(link('c@d.example', { kind: 'mailto', address: 'mailto:c@d.example' })),
        paragraph(link('notes', { kind: 'relative', address: 'docs/e.md' })),
      ]),
    )
    const lines = Array.from(container.querySelectorAll('p')).map((p) => p.textContent)
    expect(lines).toEqual(['c@d.example (mailto:c@d.example)', 'notes (docs/e.md)'])
  })

  it('shows an image as a labelled placeholder with its alt text and address, fetching nothing', () => {
    const container = renderMessage(
      doc([
        paragraph({ kind: 'image', alt: 'a chart', target: { kind: 'https', address: 'https://f.example/g.png' } }),
        paragraph({ kind: 'image', alt: '', target: { kind: 'http', address: 'http://f.example/h.png' } }),
        paragraph({ kind: 'image', alt: 'tracker', target: { kind: 'removed' } }),
      ]),
    )
    const lines = Array.from(container.querySelectorAll('p')).map((p) => p.textContent)
    expect(lines).toEqual([
      'image, not loaded: a chart (https://f.example/g.png)',
      'image, not loaded: no description (http://f.example/h.png, not secure)',
      'image, not loaded: tracker (address removed)',
    ])
    expectInert(container)
  })
})

describe('RichMessage raw HTML, shown as code', () => {
  // S7, S8 (L30): raw HTML is never interpreted, only shown as written --
  // a block as a code block of language `html`, an inline tag as inline code.
  const HOSTILE_BLOCK =
    '<script>window.__canary = 1</script>\n  <img src=x onerror="alert(1)">\n\n\t<iframe src="https://evil.example/"></iframe>\n<style>body{display:none}</style>\n'

  it('shows a hostile HTML block as the text of one code element, byte for byte, creating no element', () => {
    const container = renderMessage(doc([{ kind: 'code-block', language: 'html', text: HOSTILE_BLOCK }]))
    const codes = container.querySelectorAll('pre code')
    expect(codes).toHaveLength(1)
    expect(codes[0]?.textContent).toBe(HOSTILE_BLOCK)
    expect(codes[0]?.childElementCount).toBe(0)
    expect(container.textContent).toContain('code: html')
    expectInert(container)
  })

  it('shows each hostile inline tag as the text of its own code element, byte for byte, creating no element', () => {
    const tags = ['<b onclick="steal()">', '</b>', '<!-- <script>x()</script> -->', "<a href='javascript:alert(1)'>"]
    const container = renderMessage(
      doc([paragraph(text('a '), code(tags[0]!), text('bold'), code(tags[1]!), code(tags[2]!), code(tags[3]!))]),
    )
    const codes = Array.from(container.querySelectorAll('p > code'))
    expect(codes.map((element) => element.textContent)).toEqual(tags)
    for (const element of codes) expect(element.childElementCount).toBe(0)
    expect(container.querySelector('p')?.textContent).toBe(`a ${tags[0]}bold${tags.slice(1).join('')}`)
    expect(container.querySelectorAll('b')).toHaveLength(0)
    expectInert(container)
  })

  it('keeps the lines and indentation of a multi-line inline tag, stripping only the other control characters', () => {
    const tag = `<span\n    title="x"${ESC}${RLO}\n\tdata-y="z">`
    const container = renderMessage(doc([paragraph(text('before '), code(tag), text(' after'))]))
    const element = container.querySelector('p > code')
    expect(element?.textContent).toBe('<span\n    title="x"\n\tdata-y="z">')
    // `white-space: pre-wrap` (RichText.css) shows those newlines; Vitest
    // loads no stylesheet, so the class is what this can check.
    expect(element?.getAttribute('class')).toBe('rich-inline-code')
    expectInert(container)
  })

  it('announces nothing about HTML: nothing was removed', () => {
    const container = renderMessage(doc([paragraph(text('x '), code('<b>'))]))
    expect(container.textContent).not.toMatch(/removed|fragment/)
  })

  it('renders an old payload still carrying strippedHtml normally, the field ignored', () => {
    const container = renderMessage({ blocks: [paragraph({ kind: 'strong', children: [text('bold')] })], strippedHtml: 3 })
    expect(container.querySelector('strong')?.textContent).toBe('bold')
    expect(container.querySelector('.rich-text')?.textContent).toBe('bold')
    expect(container.querySelector('button')?.textContent).toBe('Original text')
  })
})

describe('RichMessage original text', () => {
  it('switches between formatted and original text with a keyboard-operable toggle button', () => {
    const original = `**bold**${ESC} [x](javascript:alert(1)) <b>y</b>`
    const container = renderMessage(doc([paragraph({ kind: 'strong', children: [text('bold')] })]), original)
    const button = screen.getByRole('button', { name: 'Original text' }) as HTMLButtonElement
    expect(button.type).toBe('button')
    expect(button.disabled).toBe(false)
    expect(button.getAttribute('aria-pressed')).toBe('false')
    expect(container.querySelector('strong')?.textContent).toBe('bold')

    fireEvent.click(button)
    expect(button.getAttribute('aria-pressed')).toBe('true')
    expect(container.querySelector('strong')).toBeNull()
    expect(container.textContent).toContain('**bold** [x](javascript:alert(1)) <b>y</b>')
    expect(container.querySelector('b')).toBeNull()
    expectInert(container)

    fireEvent.click(button)
    expect(button.getAttribute('aria-pressed')).toBe('false')
    expect(container.querySelector('strong')?.textContent).toBe('bold')
  })
})

describe('RichMessage without formatting', () => {
  it('renders exactly as a message without rich, with no toggle, when the tree is the original text and nothing else', () => {
    const container = renderMessage(doc([paragraph(text('hello, world'))]), 'hello, world')
    const plain = render(<PlainTextLine text="hello, world" />).container
    expect(container.innerHTML).toBe(plain.innerHTML)
    expect(container.querySelector('button')).toBeNull()
  })

  it.each([
    ['text the tree does not show', doc([paragraph(text('hello'))]), 'hello\n\n[hidden]: https://a.example "words"'],
    ['an inline HTML tag', doc([paragraph(text('hello'), code('<br>'))]), 'hello<br>'],
    ['an inline that is not text', doc([paragraph({ kind: 'code', text: 'hello' })]), 'hello'],
    ['a second block', doc([paragraph(text('hello')), { kind: 'rule' }]), 'hello'],
    ['a block that is not a paragraph', doc([{ kind: 'code-block', language: null, text: 'hello' }]), 'hello'],
  ])('keeps the toggle for %s', (_case, rich, original) => {
    const container = renderMessage(rich, original)
    expect(container.querySelector('button')?.textContent).toBe('Original text')
  })
})

describe('RichMessage with nothing to show', () => {
  it.each([
    ['no block at all', []],
    ['an empty paragraph', [paragraph()]],
    ['only blank text, nested', [{ kind: 'block-quote', blocks: [paragraph(text(' '), { kind: 'soft-break' }, { kind: 'emphasis', children: [text('')] })] }]],
    ['an empty list item', [{ kind: 'list', start: 1, items: [[]] }]],
    ['an empty table', [{ kind: 'table', alignments: ['none'], header: [[]], rows: [[[]]] }]],
    ['an empty code block', [{ kind: 'code-block', language: null, text: '\n' }]],
  ] as [string, RichBlock[]][])('shows the original text instead of a blank: %s', (_case, blocks) => {
    const original = '[unused]: https://example.test/definition'
    const container = renderMessage(doc(blocks), original)
    expect(container.textContent).toBe(original)
    expect(container.querySelector('button')).toBeNull()
  })

  it.each([
    ['an image without alt text', [paragraph({ kind: 'image', alt: '', target: { kind: 'removed' } })], 'image, not loaded'],
    ['a link without text', [paragraph({ kind: 'link', children: [], target: { kind: 'https', address: 'https://a.example' } })], 'https://a.example'],
    ['a code language alone', [{ kind: 'code-block', language: 'sh', text: '' }], 'code: sh'],
  ] as [string, RichBlock[], string][])('still formats %s', (_case, blocks, shown) => {
    expect(renderMessage(doc(blocks)).querySelector('.rich-text')?.textContent).toContain(shown)
  })

  it('still draws a rule on its own', () => {
    expect(renderMessage(doc([{ kind: 'rule' }]), '---').querySelector('hr')).not.toBeNull()
  })
})

describe('RichMessage defence in depth', () => {
  it.each([
    ['blocks', { blocks: Array(1) }],
    ['inlines', { blocks: [{ kind: 'paragraph', inlines: Array(1) }] }],
    ['items', { blocks: [{ kind: 'list', start: null, items: Array(1) }] }],
    ['cells', { blocks: [{ kind: 'table', alignments: [], header: Array(1), rows: [] }] }],
    ['rows', { blocks: [{ kind: 'table', alignments: [], header: [], rows: Array(1) }] }],
    ['alignments', { blocks: [paragraph(text('x')), { kind: 'table', alignments: Array(1), header: [], rows: [] }] }],
  ])('falls back to plain text for an array with a hole: %s', (_case, rich) => {
    expect(renderMessage(rich).textContent).toBe('the original text')
  })

  it('strips control and format characters from every string again: text, code, alt, address, heading', () => {
    const container = renderMessage(
      doc([
        { kind: 'heading', level: 1, inlines: [text(`h${ESC}${RLO}`)] },
        paragraph(
          text(`t${ESC}\u200b`),
          { kind: 'code', text: `c${RLO}` },
          link(`l${ESC}`, { kind: 'https', address: `https://a.example/${RLO}x` }),
          { kind: 'image', alt: `alt${ESC}`, target: { kind: 'relative', address: `img${ESC}.png` } },
        ),
        { kind: 'table', alignments: ['none'], header: [[text(`th${ESC}`)]], rows: [[[text(`td${RLO}`)]]] },
      ]),
    )
    const shown = container.textContent ?? ''
    for (const control of [ESC, RLO, '\u200b']) expect(shown).not.toContain(control)
    expect(shown).toContain('https://a.example/x')
    expect(shown).toContain('img.png')
  })

  it('renders text that looks like HTML as literal text', () => {
    const container = renderMessage(
      doc([paragraph(text('<script>alert(1)</script><img src=x onerror=alert(1)><a href="javascript:x">y</a>'))]),
    )
    expect(container.textContent).toContain('<script>alert(1)</script><img src=x onerror=alert(1)><a href="javascript:x">y</a>')
    expectInert(container)
  })

  it('ignores every field a forged payload adds: an href, a style, a class, an id, an HTML string', () => {
    const forged = {
      blocks: [
        {
          kind: 'paragraph',
          className: 'evil',
          id: 'evil',
          style: { color: 'red' },
          dangerouslySetInnerHTML: { __html: '<script>alert(1)</script>' },
          html: '<iframe src="https://evil.example"></iframe>',
          inlines: [
            {
              kind: 'link',
              href: 'javascript:alert(1)',
              children: [{ kind: 'text', text: 'go', html: '<img src=x>' }],
              target: { kind: 'https', address: 'https://a.example/', href: 'javascript:alert(2)' },
            },
            { kind: 'image', alt: 'pic', src: 'https://evil.example/p.png', target: { kind: 'removed', address: 'javascript:x' } },
          ],
        },
        { kind: 'code-block', language: 'js', text: 'x', className: 'language-js', onClick: 'alert(1)' },
      ],
      html: '<form action="https://evil.example"></form>',
    }
    const container = renderMessage(forged)
    expect(container.querySelector('p')?.textContent).toBe('go (https://a.example/)image, not loaded: pic (address removed)')
    const shown = container.textContent ?? ''
    for (const leaked of ['javascript', 'evil', '<img', '<iframe', '<script', '<form']) {
      expect(shown).not.toContain(leaked)
    }
    expectInert(container)
  })

  it.each([
    ['an unknown block kind', doc([{ kind: 'raw-html', html: '<b>x</b>' } as unknown as RichBlock])],
    ['an unknown inline kind', doc([paragraph({ kind: 'anchor', href: 'https://a.example' } as unknown as RichInline)])],
    ['an unknown target kind', doc([paragraph(link('x', { kind: 'javascript', address: 'javascript:1' } as unknown as RichTarget))])],
    ['a heading level outside 1 to 6', doc([{ kind: 'heading', level: 0, inlines: [] }])],
    ['a text that is not a string', doc([paragraph({ kind: 'text', text: { __html: '<b>x</b>' } } as unknown as RichInline)])],
    ['blocks that are not a list', { blocks: { kind: 'paragraph' } }],
    ['an inline code that is not a string', doc([paragraph({ kind: 'code', text: ['<b>'] } as unknown as RichInline)])],
    ['an unknown alignment', doc([{ kind: 'table', alignments: ['justify'], header: [], rows: [] } as unknown as RichBlock])],
    ['null', null],
    ['a string', '<b>x</b>'],
  ])('falls back to the plain text of the whole message for %s, never a crash or a blank', (_label, rich) => {
    const original = `**the** <b>original</b>${ESC} text`
    const container = renderMessage(rich, original)
    expect(container.textContent).toBe('**the** <b>original</b> text')
    expect(container.querySelector('b')).toBeNull()
    expect(screen.queryByRole('button', { name: 'Original text' })).toBeNull()
    expectInert(container)
  })

  it('falls back to plain text for a forged tree nested deeper than the core bound', () => {
    let blocks: RichBlock[] = [paragraph(text('deep'))]
    for (let depth = 0; depth < 40; depth += 1) blocks = [{ kind: 'block-quote', blocks }]
    const container = renderMessage(doc(blocks), 'deep original')
    expect(container.textContent).toBe('deep original')
    expect(container.querySelector('blockquote')).toBeNull()
  })

  it('formats a message of exactly 5,000 nodes and shows one of 5,001 as plain text, as before RM-1', () => {
    // A paragraph is one node, each of its inlines one more.
    const atBound = renderMessage(doc([paragraph(...Array.from({ length: 4_999 }, () => text('x')))]), 'at the bound')
    expect(atBound.querySelector('.rich-text p')?.textContent).toBe('x'.repeat(4_999))
    expect(atBound.querySelector('button')?.textContent).toBe('Original text')

    const past = renderMessage(doc([paragraph(...Array.from({ length: 5_000 }, () => text('y')))]), 'past the bound')
    expect(past.innerHTML).toBe('<span>past the bound</span>')
  })

  it('counts the nodes of a message it formats, and none for one it shows as plain text', () => {
    const list: RichBlock = { kind: 'list', start: null, items: [[paragraph(text('a'))], []] }
    const table: RichBlock = { kind: 'table', alignments: ['none'], header: [[text('h')]], rows: [[[text('c')], []]] }
    // list 1 + two items 2 + paragraph 1 + text 1; table 1 + header row 1 + cell 1 + text 1 + row 1 + two cells 2 + text 1.
    expect(richNodeCount('md', doc([list, table]))).toBe(5 + 8)
    expect(richNodeCount('plain', doc([paragraph(text('plain'))]))).toBe(0)
    expect(richNodeCount('blank', doc([paragraph()]))).toBe(0)
    expect(richNodeCount('forged', { blocks: [{ kind: 'html' }] } as unknown as RichDocument)).toBe(0)
    expect(richNodeCount('wide', doc([paragraph(...Array.from({ length: 5_000 }, () => text('y')))]))).toBe(0)
  })

  it('falls back to plain text for a forged tree holding more nodes than the core bound', () => {
    const inlines = Array.from({ length: 20_001 }, () => text('x'))
    const container = renderMessage(doc([paragraph(...inlines)]), 'wide original')
    expect(container.textContent).toBe('wide original')
  })

  it('renders long unbroken text and addresses whole, inside the wrapping container', () => {
    const long = 'a'.repeat(10_000)
    const address = `https://a.example/${'b'.repeat(5_000)}`
    const container = renderMessage(doc([paragraph(text(long), link('x', { kind: 'https', address }))]))
    expect(container.textContent).toContain(long)
    expect(container.textContent).toContain(address)
    // `.rich-text` wraps anywhere (`RichText.css`); Vitest loads no
    // stylesheet, so the class is what this can check.
    expect(container.querySelector('.rich-text')).not.toBeNull()
  })
})

const RICH_TEXT_SOURCE = RICH_TEXT_COMPONENT + RICH_TEXT_TREE

describe('RichText source', () => {
  it('names no HTML sink and no element that could fetch, navigate, run or submit', () => {
    for (const sink of [
      'dangerouslySetInnerHTML',
      'innerHTML',
      'outerHTML',
      'insertAdjacentHTML',
      'DOMParser',
      'createContextualFragment',
      'document.write',
      'srcdoc',
      'href',
      'src=',
      'style=',
      'className={`',
      '<a ',
      '<a>',
      '<img',
      '<iframe',
      '<form',
      '<script',
      '<style',
    ]) {
      expect(RICH_TEXT_SOURCE.includes(sink), sink).toBe(false)
    }
  })
})
