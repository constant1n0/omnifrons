//! The Markdown sanitizer: an agent's untrusted Markdown in, the domain's
//! [`RichDocument`] out (ADR-0002 remediation RM-1;
//! `docs/renderer-content-security.md` § Content classes and rendering
//! modes, RCS-001-R2, R3, R7, R9, R18).
//!
//! [`sanitize_markdown`] parses with `pulldown-cmark`, built without its
//! HTML generator, and maps its event stream onto
//! `omnifrons_domain::rich_text`'s closed tree. No `pulldown-cmark` type
//! leaves this module. The safety boundary is that tree, which cannot
//! hold markup: what the parser recognizes, or fails to recognize, can
//! only change which text lands where.
//!
//! ## What the parser is asked to recognize
//!
//! Standard Markdown plus tables and YAML-style metadata blocks. Strikethrough,
//! footnotes, task lists, math, smart punctuation, heading attributes,
//! GitHub alert quotes, definition lists, superscript, subscript and
//! wiki links stay off, so their markup stays literal text. An event
//! only those options produce is not mapped: it fails the whole document
//! closed (`None`) rather than guessing.
//!
//! ## Mapping
//!
//! - Raw HTML is never interpreted, here or by any surface: it is shown
//!   as written. An HTML block becomes a code block of its source, every
//!   character and line of it (language [`RAW_HTML_LANGUAGE`]); an inline
//!   tag, comment or similar becomes inline code. Nothing is removed, so a
//!   reader sees what the agent wrote, and no reading of malformed HTML
//!   can lose or reorder a word (R18).
//! - A metadata block is [`Block::FrontMatter`] only when it starts at
//!   the first byte of the input. `pulldown-cmark` also recognizes one
//!   after any blank line; that one becomes a paragraph of its lines.
//! - A table row's cells past the header's count, which the table syntax
//!   itself ignores, are kept as one more cell of literal text, so no
//!   word of them is lost.
//! - A tight list item's text becomes a paragraph, as a loose one's is.
//! - A link or image address is classified by
//!   [`Target::from_address`]; an e-mail autolink's address gains its
//!   implied `mailto:` first. An autolink's text is its address, so an
//!   autolink whose target is removed keeps no text either.
//! - Every line ending becomes `\n` before parsing (see
//!   `normalize_line_endings`).
//! - Every string loses the control and format characters
//!   [`rich_text::is_stripped_control`] names; code and front matter keep
//!   their newlines.
//!
//! Link and image titles, link reference definitions and the label of
//! an unresolved reference are dropped or left literal exactly as the
//! Markdown specification does; none of them is text a reader of the
//! rendered document would see.
//!
//! ## Limits
//!
//! An input over [`MAX_INPUT_BYTES`] is refused before parsing. The tree
//! is built with an explicit stack, never by recursion, and a node that
//! would sit deeper than [`MAX_NESTING`] or be the node past
//! [`MAX_NODES`] stops the build at once. Either way the caller gets
//! `None` and shows the original text as plain text.

use std::borrow::Cow;
use std::ops::Range;

use omnifrons_domain::rich_text::{
    self, Alignment, Block, HeadingLevel, Inline, MAX_INPUT_BYTES, MAX_NESTING, MAX_NODES,
    RichDocument, Target,
};
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag};

/// The language of the code block that shows a raw HTML block.
pub const RAW_HTML_LANGUAGE: &str = "html";

/// Sanitize `markdown` into a [`RichDocument`], or `None` when it is over
/// a limit (see the module documentation) and must be shown as plain
/// text instead.
#[must_use]
pub fn sanitize_markdown(markdown: &str) -> Option<RichDocument> {
    if markdown.len() > MAX_INPUT_BYTES {
        return None;
    }
    let markdown = normalize_line_endings(markdown);
    let options = Options::ENABLE_TABLES | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS;
    let mut builder = Builder::new(&markdown);
    for (event, range) in Parser::new_ext(&markdown, options).into_offset_iter() {
        builder.event(event, range)?;
    }
    builder.finish()
}

/// `markdown` with every line ending spelled `\n`. Markdown treats
/// `\r\n`, `\r` and `\n` alike, so this changes no structure, but
/// `pulldown-cmark` 0.13.6 drops the line after an indented code block
/// when a lone `\r` ends the blank line before it (`"    a\n\n\rb"`
/// loses `b`), which would remove text (R18).
fn normalize_line_endings(markdown: &str) -> Cow<'_, str> {
    if markdown.contains('\r') {
        Cow::Owned(markdown.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(markdown)
    }
}

/// What an open container will become once its end arrives.
enum Frame {
    /// The document, a block quote or a list item: a list of blocks.
    Blocks(BlocksKind, Vec<Block>),
    /// A list being filled with items.
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    /// A container of inlines.
    Inlines(InlinesKind, Vec<Inline>),
    /// A table being filled with rows.
    Table {
        alignments: Vec<Alignment>,
        header: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    /// A table row being filled with cells.
    Row {
        header: bool,
        cells: Vec<Vec<Inline>>,
        last_cell_end: usize,
    },
    /// A code block's raw text.
    Code {
        language: Option<String>,
        text: String,
    },
    /// A metadata block's raw text.
    Metadata { front_matter: bool, text: String },
    /// An image: its alt text accumulates from every event inside it,
    /// and `open` counts the tags opened inside it and not yet closed.
    /// `removed` is the count at which a removed autolink opened.
    Image {
        target: Target,
        alt: String,
        open: usize,
        removed: Option<usize>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlocksKind {
    Document,
    Quote,
    Item,
}

enum InlinesKind {
    /// A paragraph; `implicit` when it wraps a tight list item's text
    /// and so has no end event of its own.
    Paragraph {
        implicit: bool,
    },
    Heading(HeadingLevel),
    Emphasis,
    Strong,
    Link {
        target: Target,
        autolink: bool,
    },
    Cell,
}

/// Builds the tree from `pulldown-cmark`'s events with an explicit
/// stack. `stack[0]` is the document; a frame at index `i` is a node at
/// depth `i`, and a leaf added to the top frame sits at depth
/// `stack.len()`.
struct Builder<'a> {
    source: &'a str,
    stack: Vec<Frame>,
    nodes: usize,
}

impl<'a> Builder<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            stack: vec![Frame::Blocks(BlocksKind::Document, Vec::new())],
            nodes: 0,
        }
    }

    /// Count one new node at `depth`, or `None` past either limit.
    fn count(&mut self, depth: usize) -> Option<()> {
        self.nodes += 1;
        (depth <= MAX_NESTING && self.nodes <= MAX_NODES).then_some(())
    }

    fn push(&mut self, frame: Frame) -> Option<()> {
        self.count(self.stack.len())?;
        self.stack.push(frame);
        Some(())
    }

    fn event(&mut self, event: Event<'_>, range: Range<usize>) -> Option<()> {
        if let Some(Frame::Image {
            alt, open, removed, ..
        }) = self.stack.last_mut()
        {
            match event {
                Event::Start(tag) => {
                    if removed.is_none() && is_removed_autolink(&tag) {
                        *removed = Some(*open);
                    }
                    *open += 1;
                }
                Event::End(_) if *open > 0 => {
                    *open -= 1;
                    if *removed == Some(*open) {
                        *removed = None;
                    }
                }
                Event::End(_) => return self.close(range),
                Event::Text(_) if removed.is_some() => {}
                Event::Text(s) | Event::Code(s) => alt.push_str(&s),
                Event::SoftBreak | Event::HardBreak => alt.push(' '),
                Event::InlineHtml(s) | Event::Html(s) => alt.push_str(&one_line(&s)),
                _ => return None,
            }
            return Some(());
        }
        match event {
            Event::Start(tag) => self.start(tag, &range),
            Event::End(_) => {
                self.close_implicit_paragraph()?;
                self.close(range)
            }
            Event::Text(s) => match self.stack.last_mut()? {
                // A removed autolink's text is its address: not kept, and
                // so not counted either.
                Frame::Inlines(
                    InlinesKind::Link {
                        target: Target::Removed,
                        autolink: true,
                    },
                    _,
                ) => Some(()),
                Frame::Code { text, .. } | Frame::Metadata { text, .. } => {
                    text.push_str(&s);
                    Some(())
                }
                _ => self.text(&rich_text::strip_control_characters(&s)),
            },
            Event::Html(s) if matches!(self.stack.last(), Some(Frame::Code { .. })) => {
                if let Some(Frame::Code { text, .. }) = self.stack.last_mut() {
                    text.push_str(&s);
                }
                Some(())
            }
            // One tag, comment or similar, kept as it is written.
            Event::InlineHtml(s) | Event::Html(s) => self.inline_leaf(Inline::Code(
                rich_text::strip_control_characters_keeping_newlines(&s),
            )),
            Event::Code(s) => {
                self.inline_leaf(Inline::Code(rich_text::strip_control_characters(&s)))
            }
            Event::SoftBreak => self.inline_leaf(Inline::SoftBreak),
            Event::HardBreak => self.inline_leaf(Inline::HardBreak),
            Event::Rule => self.block_leaf(Block::Rule),
            Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::FootnoteReference(_)
            | Event::TaskListMarker(_) => None,
        }
    }

    fn start(&mut self, tag: Tag<'_>, range: &Range<usize>) -> Option<()> {
        let frame = match tag {
            Tag::Emphasis => {
                return self.inline_frame(Frame::Inlines(InlinesKind::Emphasis, vec![]));
            }
            Tag::Strong => return self.inline_frame(Frame::Inlines(InlinesKind::Strong, vec![])),
            Tag::Link {
                link_type,
                dest_url,
                ..
            } => {
                let autolink = matches!(link_type, LinkType::Autolink | LinkType::Email);
                let target = if link_type == LinkType::Email {
                    Target::from_address(&format!("mailto:{dest_url}"))
                } else {
                    Target::from_address(&dest_url)
                };
                let kind = InlinesKind::Link { target, autolink };
                return self.inline_frame(Frame::Inlines(kind, vec![]));
            }
            Tag::Image { dest_url, .. } => {
                let target = Target::from_address(&dest_url);
                return self.inline_frame(Frame::Image {
                    target,
                    alt: String::new(),
                    open: 0,
                    removed: None,
                });
            }
            Tag::Paragraph => Frame::Inlines(InlinesKind::Paragraph { implicit: false }, vec![]),
            Tag::Heading { level, .. } => {
                let level = HeadingLevel::new(match level {
                    pulldown_cmark::HeadingLevel::H1 => 1,
                    pulldown_cmark::HeadingLevel::H2 => 2,
                    pulldown_cmark::HeadingLevel::H3 => 3,
                    pulldown_cmark::HeadingLevel::H4 => 4,
                    pulldown_cmark::HeadingLevel::H5 => 5,
                    pulldown_cmark::HeadingLevel::H6 => 6,
                })?;
                Frame::Inlines(InlinesKind::Heading(level), vec![])
            }
            Tag::BlockQuote(_) => Frame::Blocks(BlocksKind::Quote, vec![]),
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        let info = rich_text::strip_control_characters(&info);
                        let info = info.trim();
                        (!info.is_empty()).then(|| info.to_string())
                    }
                    CodeBlockKind::Indented => None,
                };
                Frame::Code {
                    language,
                    text: String::new(),
                }
            }
            Tag::HtmlBlock => Frame::Code {
                language: Some(RAW_HTML_LANGUAGE.to_string()),
                text: String::new(),
            },
            Tag::List(start) => Frame::List {
                start,
                items: vec![],
            },
            Tag::Item => Frame::Blocks(BlocksKind::Item, vec![]),
            Tag::Table(alignments) => Frame::Table {
                alignments: alignments.into_iter().map(alignment).collect(),
                header: vec![],
                rows: vec![],
            },
            Tag::TableHead => Frame::Row {
                header: true,
                cells: vec![],
                last_cell_end: range.start,
            },
            Tag::TableRow => Frame::Row {
                header: false,
                cells: vec![],
                last_cell_end: range.start,
            },
            Tag::TableCell => Frame::Inlines(InlinesKind::Cell, vec![]),
            Tag::MetadataBlock(_) => {
                return self.push_text_block(Frame::Metadata {
                    front_matter: range.start == 0,
                    text: String::new(),
                });
            }
            Tag::FootnoteDefinition(_)
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::Strikethrough
            | Tag::Superscript
            | Tag::Subscript => return None,
        };
        self.close_implicit_paragraph()?;
        self.push(frame)
    }

    /// Open a metadata block. It holds only raw text, and the nodes it
    /// becomes are counted when it closes.
    fn push_text_block(&mut self, frame: Frame) -> Option<()> {
        self.close_implicit_paragraph()?;
        self.stack.push(frame);
        Some(())
    }

    /// Close the top frame, whose end event spans `range`, and attach
    /// what it became to its parent.
    fn close(&mut self, range: Range<usize>) -> Option<()> {
        let frame = self.stack.pop()?;
        match frame {
            Frame::Blocks(BlocksKind::Document, _) => None,
            Frame::Blocks(BlocksKind::Quote, blocks) => {
                self.attach_block(Block::BlockQuote(blocks))
            }
            Frame::Blocks(BlocksKind::Item, blocks) => match self.stack.last_mut()? {
                Frame::List { items, .. } => {
                    items.push(blocks);
                    Some(())
                }
                _ => None,
            },
            Frame::List { start, items } => self.attach_block(Block::List { start, items }),
            Frame::Inlines(kind, inlines) => match kind {
                InlinesKind::Paragraph { .. } => self.attach_block(Block::Paragraph(inlines)),
                InlinesKind::Heading(level) => self.attach_block(Block::Heading { level, inlines }),
                InlinesKind::Emphasis => self.attach_inline(Inline::Emphasis(inlines)),
                InlinesKind::Strong => self.attach_inline(Inline::Strong(inlines)),
                InlinesKind::Link { target, .. } => self.attach_inline(Inline::Link {
                    children: inlines,
                    target,
                }),
                InlinesKind::Cell => match self.stack.last_mut()? {
                    Frame::Row {
                        cells,
                        last_cell_end,
                        ..
                    } => {
                        cells.push(inlines);
                        *last_cell_end = range.end;
                        Some(())
                    }
                    _ => None,
                },
            },
            Frame::Table {
                alignments,
                header,
                rows,
            } => self.attach_block(Block::Table {
                alignments,
                header,
                rows,
            }),
            Frame::Row {
                header,
                mut cells,
                last_cell_end,
            } => {
                if !header {
                    let rest = self.source.get(last_cell_end..range.end)?;
                    self.keep_ignored_cells(rest, &mut cells)?;
                }
                match self.stack.last_mut()? {
                    Frame::Table {
                        header: table_header,
                        rows,
                        ..
                    } => {
                        if header {
                            *table_header = cells;
                        } else {
                            rows.push(cells);
                        }
                        Some(())
                    }
                    _ => None,
                }
            }
            Frame::Code { language, text } => self.attach_block(Block::CodeBlock {
                language,
                text: rich_text::strip_control_characters_keeping_newlines(&text),
            }),
            Frame::Metadata {
                front_matter: true,
                text,
            } => self.block_leaf(Block::FrontMatter(
                rich_text::strip_control_characters_keeping_newlines(&text),
            )),
            Frame::Metadata { text, .. } => self.lines_paragraph(&text),
            Frame::Image { target, alt, .. } => self.attach_inline(Inline::Image {
                alt: rich_text::strip_control_characters(&alt),
                target,
            }),
        }
    }

    /// Keep `rest`, the literal text of a body row past its last parsed
    /// cell, as one more cell of `cells` when it holds any text.
    fn keep_ignored_cells(&mut self, rest: &str, cells: &mut Vec<Vec<Inline>>) -> Option<()> {
        let rest = rest.trim();
        let rest = rest.strip_prefix('|').unwrap_or(rest).trim_end();
        let rest = if rest.ends_with("\\|") {
            rest
        } else {
            rest.strip_suffix('|').unwrap_or(rest)
        };
        let text = rich_text::strip_control_characters(rest);
        let text = text.trim();
        if text.is_empty() {
            return Some(());
        }
        // The cell sits one level below the row being closed, which is
        // no longer on the stack; its text one level below that.
        let row_depth = self.stack.len();
        self.count(row_depth + 1)?;
        self.count(row_depth + 2)?;
        cells.push(vec![Inline::Text(text.to_string())]);
        Some(())
    }

    /// A paragraph of the non-empty lines of `text`, joined by soft
    /// breaks; nothing when every line is empty.
    fn lines_paragraph(&mut self, text: &str) -> Option<()> {
        let lines: Vec<String> = text
            .split('\n')
            .map(|line| rich_text::strip_control_characters(line).trim().to_string())
            .filter(|line| !line.is_empty())
            .collect();
        if lines.is_empty() {
            return Some(());
        }
        let depth = self.stack.len();
        self.count(depth)?;
        let mut inlines = Vec::with_capacity(lines.len() * 2);
        for line in lines {
            if !inlines.is_empty() {
                self.count(depth + 1)?;
                inlines.push(Inline::SoftBreak);
            }
            self.count(depth + 1)?;
            inlines.push(Inline::Text(line));
        }
        self.attach_block(Block::Paragraph(inlines))
    }

    /// Append `text` to the open inline container, merging it into a
    /// text node that is already last there.
    fn text(&mut self, text: &str) -> Option<()> {
        if text.is_empty() {
            return Some(());
        }
        self.open_implicit_paragraph()?;
        if let Some(Frame::Inlines(_, inlines)) = self.stack.last_mut()
            && let Some(Inline::Text(last)) = inlines.last_mut()
        {
            last.push_str(text);
            return Some(());
        }
        self.inline_leaf(Inline::Text(text.to_string()))
    }

    fn inline_leaf(&mut self, inline: Inline) -> Option<()> {
        self.open_implicit_paragraph()?;
        self.count(self.stack.len())?;
        self.attach_inline(inline)
    }

    fn inline_frame(&mut self, frame: Frame) -> Option<()> {
        self.open_implicit_paragraph()?;
        self.push(frame)
    }

    fn block_leaf(&mut self, block: Block) -> Option<()> {
        self.close_implicit_paragraph()?;
        self.count(self.stack.len())?;
        self.attach_block(block)
    }

    fn attach_inline(&mut self, inline: Inline) -> Option<()> {
        match self.stack.last_mut()? {
            Frame::Inlines(_, inlines) => {
                inlines.push(inline);
                Some(())
            }
            _ => None,
        }
    }

    fn attach_block(&mut self, block: Block) -> Option<()> {
        match self.stack.last_mut()? {
            Frame::Blocks(_, blocks) => {
                blocks.push(block);
                Some(())
            }
            _ => None,
        }
    }

    /// Inline content arriving straight inside a list of blocks (a tight
    /// list item's text) opens a paragraph to hold it.
    fn open_implicit_paragraph(&mut self) -> Option<()> {
        if matches!(self.stack.last(), Some(Frame::Blocks(..))) {
            self.push(Frame::Inlines(
                InlinesKind::Paragraph { implicit: true },
                vec![],
            ))?;
        }
        Some(())
    }

    /// Close an implicit paragraph before a block or the end of its
    /// container.
    fn close_implicit_paragraph(&mut self) -> Option<()> {
        if let Some(Frame::Inlines(InlinesKind::Paragraph { implicit: true }, _)) =
            self.stack.last()
        {
            let Some(Frame::Inlines(_, inlines)) = self.stack.pop() else {
                return None;
            };
            self.attach_block(Block::Paragraph(inlines))?;
        }
        Some(())
    }

    fn finish(mut self) -> Option<RichDocument> {
        self.close_implicit_paragraph()?;
        let Some(Frame::Blocks(BlocksKind::Document, blocks)) = self.stack.pop() else {
            return None;
        };
        if !self.stack.is_empty() {
            return None;
        }
        let document = RichDocument::new(blocks);
        // The builder keeps every invariant the domain checks; a document
        // it got wrong is refused, and a test build says so.
        debug_assert!(document.is_ok(), "{:?}", document.err());
        document.ok()
    }
}

/// `text` on one line: newlines turned to spaces, control characters
/// stripped.
fn one_line(text: &str) -> String {
    rich_text::strip_control_characters(&text.replace(['\n', '\r'], " "))
}

/// Whether `tag` is an autolink whose address is removed.
fn is_removed_autolink(tag: &Tag<'_>) -> bool {
    matches!(tag, Tag::Link { link_type: LinkType::Autolink, dest_url, .. }
        if Target::from_address(dest_url) == Target::Removed)
}

fn alignment(alignment: pulldown_cmark::Alignment) -> Alignment {
    match alignment {
        pulldown_cmark::Alignment::None => Alignment::None,
        pulldown_cmark::Alignment::Left => Alignment::Left,
        pulldown_cmark::Alignment::Center => Alignment::Center,
        pulldown_cmark::Alignment::Right => Alignment::Right,
    }
}
