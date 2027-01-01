//! Rich-text documents: the sanitized tree an agent's Markdown becomes
//! (ADR-0002 remediation RM-1; `docs/renderer-content-security.md`
//! § Content classes and rendering modes).
//!
//! An agent writes Markdown, and whatever it writes is untrusted. The
//! renderer must never receive it as HTML, so the core hands over this
//! tree instead: a closed set of blocks and inlines, none of which can
//! hold markup. A string in this tree is always shown as text, never
//! interpreted, and no variant names a raw HTML element, an attribute, a
//! style or a script. That type is the safety boundary
//! (RCS-001-R2, R3): what a parser recognized, or failed to recognize,
//! cannot widen it.
//!
//! ## Model
//!
//! A [`RichDocument`] is a list of [`Block`]s. Raw HTML found in the
//! Markdown is in it only as the text of code. Links and images carry
//! a [`Target`] classified from their address by [`Target::from_address`]:
//! `https`, `http` (insecure), `mailto`, a relative reference, or
//! [`Target::Removed`] for every other scheme, which keeps no trace of
//! the address it replaced (RCS-001-R7, R9).
//!
//! ## Invariants
//!
//! [`RichDocument::new`] is the only way to build a document, and it
//! refuses one that breaks any of these:
//!
//! - nesting is at most [`MAX_NESTING`] levels and the tree has at most
//!   [`MAX_NODES`] nodes (see [`RichDocument::new`] for how both are
//!   counted), so building, comparing, cloning, formatting and dropping a
//!   document recurse a bounded number of frames;
//! - no text, alt text, code-block language or address holds a character
//!   [`is_stripped_control`] names, and neither does code, inline or in a
//!   block, or front matter, except that they may hold a newline;
//! - every [`Target`] is the one [`Target::from_address`] gives for its
//!   own address.
//!
//! The bound on nesting is a property of a [`RichDocument`], not of a
//! [`Block`] or an [`Inline`] built by hand: a caller that builds a
//! nested value deeper than [`MAX_NESTING`] outside a document owns that
//! value's recursion. One handed to [`RichDocument::new`] is refused and
//! dropped without any.

use std::net::{Ipv4Addr, Ipv6Addr};

use thiserror::Error;

/// The largest Markdown input, in UTF-8 bytes, a sanitizer turns into a
/// [`RichDocument`]; a longer input is shown as plain text instead.
pub const MAX_INPUT_BYTES: usize = 256 * 1024;

/// The deepest a node may sit in a [`RichDocument`]: a top-level block is
/// at depth 1.
pub const MAX_NESTING: usize = 32;

/// The most nodes a [`RichDocument`] may hold.
pub const MAX_NODES: usize = 20_000;

/// The characters stripped from every string in this tree, as inclusive
/// ranges. Mirrors `renderer/src/controlCharacters.ts`
/// (`isStrippableControlCodePoint`): C0 controls except tab, DEL, C1
/// controls, the zero-width space/non-joiner/joiner, the directional
/// marks, the bidi embeddings and overrides, the bidi isolates, and the
/// line and paragraph separators. Change both together; the domain test
/// `stripped_set_equals_the_renderer_ranges` reads that file and fails
/// when they drift.
const STRIPPED_RANGES: [(char, char); 9] = [
    ('\u{0}', '\u{8}'),
    ('\u{a}', '\u{1f}'),
    ('\u{7f}', '\u{7f}'),
    ('\u{80}', '\u{9f}'),
    ('\u{200b}', '\u{200d}'),
    ('\u{200e}', '\u{200f}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2066}', '\u{2069}'),
    ('\u{2028}', '\u{2029}'),
];

/// Whether `c` is one of the control or format characters this tree
/// never holds: the set `renderer/src/controlCharacters.ts` strips from
/// plain text.
#[must_use]
pub fn is_stripped_control(c: char) -> bool {
    STRIPPED_RANGES
        .iter()
        .any(|&(low, high)| (low..=high).contains(&c))
}

/// `text` without any character [`is_stripped_control`] names. Tab is
/// kept, exactly as the renderer keeps it.
#[must_use]
pub fn strip_control_characters(text: &str) -> String {
    text.chars().filter(|&c| !is_stripped_control(c)).collect()
}

/// [`strip_control_characters`], keeping newlines: the form a code
/// block's text and front matter take.
#[must_use]
pub fn strip_control_characters_keeping_newlines(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || !is_stripped_control(c))
        .collect()
}

/// A sanitized rich-text document. Built only by [`RichDocument::new`],
/// which checks every invariant in the module documentation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichDocument {
    blocks: Vec<Block>,
}

impl RichDocument {
    /// A document of `blocks`.
    ///
    /// Depth counts nodes on the path from the document: a top-level
    /// block is at depth 1, and each node is one deeper than the node
    /// that holds it. Every [`Block`], every [`Inline`], every list item,
    /// every table row (the header row included) and every table cell is
    /// a node; a list item sits one level below its list, a row one level
    /// below its table, and a cell one level below its row.
    ///
    /// # Errors
    ///
    /// [`RichTextError`] names the first invariant `blocks` breaks. The
    /// walk stops at the first node deeper than [`MAX_NESTING`], so a
    /// refused value is never walked past that depth.
    pub fn new(blocks: Vec<Block>) -> Result<Self, RichTextError> {
        let mut nodes = 0;
        let checked = blocks
            .iter()
            .try_for_each(|block| check_block(block, 1, &mut nodes));
        match checked {
            Ok(()) => Ok(Self { blocks }),
            Err(error) => {
                take_apart(blocks);
                Err(error)
            }
        }
    }

    /// The document's blocks, in reading order.
    #[must_use]
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }
}

/// Why [`RichDocument::new`] refused its blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RichTextError {
    /// A node sits deeper than [`MAX_NESTING`].
    #[error("rich text nests deeper than {MAX_NESTING} levels")]
    TooDeep,
    /// The tree holds more than [`MAX_NODES`] nodes.
    #[error("rich text holds more than {MAX_NODES} nodes")]
    TooManyNodes,
    /// A string holds a character [`is_stripped_control`] names.
    #[error("rich text holds a control or format character")]
    ControlCharacter,
    /// A code-block language is empty or starts or ends with whitespace.
    #[error("a code-block language is empty or not trimmed")]
    Language,
    /// A target is not the one its own address classifies as.
    #[error("a link or image target does not match its address")]
    Target,
}

/// A heading level, 1 to 6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HeadingLevel(u8);

impl HeadingLevel {
    /// `level` as a heading level, or `None` outside 1 to 6.
    #[must_use]
    pub fn new(level: u8) -> Option<Self> {
        (1..=6).contains(&level).then_some(Self(level))
    }

    /// The level, 1 to 6.
    #[must_use]
    pub fn get(self) -> u8 {
        self.0
    }
}

/// A table column's alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Alignment {
    /// No alignment given.
    None,
    /// Left-aligned.
    Left,
    /// Centered.
    Center,
    /// Right-aligned.
    Right,
}

/// A block-level node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    /// A heading.
    Heading {
        /// Its level.
        level: HeadingLevel,
        /// Its content.
        inlines: Vec<Inline>,
    },
    /// A paragraph.
    Paragraph(Vec<Inline>),
    /// A list: ordered from `start`, or unordered when `start` is `None`.
    List {
        /// The first item's number, for an ordered list.
        start: Option<u64>,
        /// The items, each a list of blocks.
        items: Vec<Vec<Block>>,
    },
    /// A block quote.
    BlockQuote(Vec<Block>),
    /// A code block, shown verbatim.
    CodeBlock {
        /// The info string its fence named, trimmed, if any: usually a
        /// language, kept whole so no word of it is lost.
        language: Option<String>,
        /// Its text; may hold newlines.
        text: String,
    },
    /// A table.
    Table {
        /// One alignment per column.
        alignments: Vec<Alignment>,
        /// The header row's cells.
        header: Vec<Vec<Inline>>,
        /// The body rows, each a list of cells.
        rows: Vec<Vec<Vec<Inline>>>,
    },
    /// A thematic break.
    Rule,
    /// Front matter, shown as data and never interpreted; may hold
    /// newlines.
    FrontMatter(String),
}

/// An inline node. No variant can hold markup a surface would interpret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    /// Text.
    Text(String),
    /// Inline code, shown verbatim; may hold newlines.
    Code(String),
    /// Emphasis.
    Emphasis(Vec<Inline>),
    /// Strong emphasis.
    Strong(Vec<Inline>),
    /// A line break that a surface may reflow.
    SoftBreak,
    /// A line break a surface keeps.
    HardBreak,
    /// A link: its text and its target. It never opens by itself.
    Link {
        /// The link's text.
        children: Vec<Inline>,
        /// Where it points.
        target: Target,
    },
    /// An image, shown as a placeholder: its alt text and its target.
    /// Nothing is fetched.
    Image {
        /// The alt text.
        alt: String,
        /// Where the image lives.
        target: Target,
    },
}

/// Where a link or image points, classified by scheme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// An `https` address.
    Https(String),
    /// An `http` address, shown as insecure.
    Http(String),
    /// A `mailto` address.
    Mailto(String),
    /// A reference with no scheme; never a network-path `//host`.
    Relative(String),
    /// Any other scheme, or an address that could be read as one. The
    /// address is not kept.
    Removed,
}

impl Target {
    /// The target `address` classifies as.
    ///
    /// The address is first cleaned: every character
    /// [`is_stripped_control`] names is removed, and so is tab, because
    /// the URL standard removes tab and newline anywhere in an address
    /// before it reads the scheme (`java\tscript:` is `javascript:` to a
    /// browser); then leading and trailing spaces are trimmed. The cleaned
    /// address is what an allowed target keeps.
    ///
    /// A scheme is an ASCII letter followed by letters, digits, `+`, `-`
    /// or `.`, up to the first `:`, compared without case. `https`,
    /// `http` and `mailto` are kept; every other scheme is removed. A web
    /// address is kept only when it names, right after `//`, the host a
    /// browser would go to, as the browser would spell it: an ASCII name,
    /// a canonical IPv4 address or a bracketed IPv6 one, then an optional
    /// port. User-info (`https://good.example@evil.example` goes to
    /// `evil.example`), backslashes, percent-encoding, non-ASCII letters
    /// (a full-width or accented name goes to another spelling) and other
    /// IPv4 notations (`127.1`) are removed: each shows one host and goes
    /// to another, or to none. An address with no such scheme is relative, unless it could still be
    /// read as something else: one starting with two slashes or
    /// backslashes in any mix (a network path to another host), or one
    /// holding a `:` before its first `/`, `?` or `#` (a Windows drive,
    /// a percent-encoded scheme, or a scheme a lenient reader might
    /// accept) is removed instead.
    #[must_use]
    pub fn from_address(address: &str) -> Self {
        let cleaned: String = address
            .chars()
            .filter(|&c| c != '\t' && !is_stripped_control(c))
            .collect();
        let cleaned = cleaned.trim_matches(' ');
        if let Some(scheme) = scheme_of(cleaned) {
            return match scheme.to_ascii_lowercase().as_str() {
                "https" if names_its_host(cleaned, scheme) => Self::Https(cleaned.to_string()),
                "http" if names_its_host(cleaned, scheme) => Self::Http(cleaned.to_string()),
                "mailto" => Self::Mailto(cleaned.to_string()),
                _ => Self::Removed,
            };
        }
        let network_path = cleaned
            .chars()
            .take(2)
            .filter(|&c| c == '/' || c == '\\')
            .count()
            == 2;
        let head = cleaned.split(['/', '?', '#']).next().unwrap_or_default();
        if network_path || head.contains(':') {
            Self::Removed
        } else {
            Self::Relative(cleaned.to_string())
        }
    }

    /// The address an allowed target keeps; `None` for [`Target::Removed`].
    #[must_use]
    pub fn address(&self) -> Option<&str> {
        match self {
            Self::Https(url) | Self::Http(url) | Self::Mailto(url) | Self::Relative(url) => {
                Some(url)
            }
            Self::Removed => None,
        }
    }
}

/// Whether the web address `address`, which starts with `scheme`, names
/// right after `://` the host a browser would go to, spelled as the browser
/// would spell it (letter case aside).
fn names_its_host(address: &str, scheme: &str) -> bool {
    let Some(rest) = address[scheme.len()..].strip_prefix("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split_once(']').is_some_and(|(host, port)| {
            host.parse::<Ipv6Addr>()
                .is_ok_and(|ip| browser_ipv6(ip).eq_ignore_ascii_case(host))
                && (port.is_empty() || is_port_suffix(port))
        });
    }
    let (host, port) = match authority.find(':') {
        Some(colon) => authority.split_at(colon),
        None => (authority, ""),
    };
    is_plain_host(host) && (port.is_empty() || is_port_suffix(port))
}

/// `ip` as a browser spells it: hexadecimal groups, never a dotted tail,
/// with the first of the longest runs of two or more zero groups written
/// as `::`.
fn browser_ipv6(ip: Ipv6Addr) -> String {
    let groups = ip.segments();
    let (mut start, mut length) = (0, 0);
    for first in 0..groups.len() {
        let run = groups[first..]
            .iter()
            .take_while(|&&group| group == 0)
            .count();
        if run > length {
            (start, length) = (first, run);
        }
    }
    let spell = |groups: &[u16]| {
        let groups: Vec<_> = groups.iter().map(|group| format!("{group:x}")).collect();
        groups.join(":")
    };
    if length < 2 {
        return spell(&groups);
    }
    format!(
        "{}::{}",
        spell(&groups[..start]),
        spell(&groups[start + length..])
    )
}

/// Whether `host` is a name of ASCII letters, digits, `-`, `_` and `.`, or
/// an IPv4 address in its one canonical form. A last label that starts a
/// number makes a browser read the whole host as IPv4, in any of several
/// spellings, so such a host must parse as the canonical one.
///
/// An `xn--` label is kept as it is written, which is how a browser spells
/// it. A malformed one is not recognized here: a browser refuses it, so it
/// goes nowhere, but it does not show one host and go to another.
fn is_plain_host(host: &str) -> bool {
    let plain = host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    let last_label = host
        .strip_suffix('.')
        .unwrap_or(host)
        .rsplit('.')
        .next()
        .unwrap_or_default();
    let numeric = last_label.chars().all(|c| c.is_ascii_digit())
        || last_label
            .strip_prefix("0x")
            .or_else(|| last_label.strip_prefix("0X"))
            .is_some_and(|digits| digits.chars().all(|c| c.is_ascii_hexdigit()));
    plain && (!numeric || host.parse::<Ipv4Addr>().is_ok())
}

/// Whether `suffix` is `:` and a port number with no leading zero.
fn is_port_suffix(suffix: &str) -> bool {
    suffix.strip_prefix(':').is_some_and(|port| {
        port.chars().all(|c| c.is_ascii_digit())
            && (port == "0" || !port.starts_with('0'))
            && port.parse::<u16>().is_ok()
    })
}

/// Drop refused `blocks` one node at a time: a tree past the depth bound
/// would otherwise recurse once per level to drop itself.
fn take_apart(mut blocks: Vec<Block>) {
    let mut inlines = Vec::new();
    while let Some(block) = blocks.pop() {
        match block {
            Block::Heading { inlines: held, .. } | Block::Paragraph(held) => inlines.extend(held),
            Block::List { items, .. } => blocks.extend(items.into_iter().flatten()),
            Block::BlockQuote(held) => blocks.extend(held),
            Block::Table { header, rows, .. } => {
                inlines.extend(header.into_iter().flatten());
                inlines.extend(rows.into_iter().flatten().flatten());
            }
            Block::CodeBlock { .. } | Block::Rule | Block::FrontMatter(_) => {}
        }
    }
    while let Some(inline) = inlines.pop() {
        if let Inline::Emphasis(held) | Inline::Strong(held) | Inline::Link { children: held, .. } =
            inline
        {
            inlines.extend(held);
        }
    }
}

/// The scheme `address` starts with, if it starts with one.
fn scheme_of(address: &str) -> Option<&str> {
    let (scheme, _) = address.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    let valid = first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some(scheme)
}

/// Check `block`, sitting at `depth`, and everything under it, counting
/// each node into `nodes`.
fn check_block(block: &Block, depth: usize, nodes: &mut usize) -> Result<(), RichTextError> {
    enter(depth, nodes)?;
    match block {
        Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
            check_inlines(inlines, depth + 1, nodes)
        }
        Block::List { items, .. } => {
            for item in items {
                enter(depth + 1, nodes)?;
                for block in item {
                    check_block(block, depth + 2, nodes)?;
                }
            }
            Ok(())
        }
        Block::BlockQuote(blocks) => {
            for block in blocks {
                check_block(block, depth + 1, nodes)?;
            }
            Ok(())
        }
        Block::CodeBlock { language, text } => {
            if let Some(language) = language {
                check_line(language)?;
                if language.is_empty() || language.trim() != language {
                    return Err(RichTextError::Language);
                }
            }
            check_multiline(text)
        }
        Block::Table { header, rows, .. } => {
            for row in std::iter::once(header).chain(rows) {
                enter(depth + 1, nodes)?;
                for cell in row {
                    enter(depth + 2, nodes)?;
                    check_inlines(cell, depth + 3, nodes)?;
                }
            }
            Ok(())
        }
        Block::Rule => Ok(()),
        Block::FrontMatter(text) => check_multiline(text),
    }
}

/// Check every inline in `inlines`, each sitting at `depth`.
fn check_inlines(inlines: &[Inline], depth: usize, nodes: &mut usize) -> Result<(), RichTextError> {
    for inline in inlines {
        enter(depth, nodes)?;
        match inline {
            Inline::Text(text) => check_line(text)?,
            Inline::Code(text) => check_multiline(text)?,
            Inline::Emphasis(children) | Inline::Strong(children) => {
                check_inlines(children, depth + 1, nodes)?;
            }
            Inline::SoftBreak | Inline::HardBreak => {}
            Inline::Link { children, target } => {
                check_target(target)?;
                check_inlines(children, depth + 1, nodes)?;
            }
            Inline::Image { alt, target } => {
                check_line(alt)?;
                check_target(target)?;
            }
        }
    }
    Ok(())
}

/// Count one node at `depth`, refusing it past either limit. Called
/// before descending, so no walk goes deeper than [`MAX_NESTING`] + 1.
fn enter(depth: usize, nodes: &mut usize) -> Result<(), RichTextError> {
    if depth > MAX_NESTING {
        return Err(RichTextError::TooDeep);
    }
    *nodes += 1;
    if *nodes > MAX_NODES {
        return Err(RichTextError::TooManyNodes);
    }
    Ok(())
}

fn check_line(text: &str) -> Result<(), RichTextError> {
    if text.chars().any(is_stripped_control) {
        return Err(RichTextError::ControlCharacter);
    }
    Ok(())
}

fn check_multiline(text: &str) -> Result<(), RichTextError> {
    if text.chars().any(|c| c != '\n' && is_stripped_control(c)) {
        return Err(RichTextError::ControlCharacter);
    }
    Ok(())
}

fn check_target(target: &Target) -> Result<(), RichTextError> {
    let Some(address) = target.address() else {
        return Ok(());
    };
    check_line(address)?;
    if Target::from_address(address) == *target {
        Ok(())
    } else {
        Err(RichTextError::Target)
    }
}
