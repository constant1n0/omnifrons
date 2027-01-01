//! A sanitized rich-text document, as it crosses IPC (ADR-0002
//! remediation RM-1, the wire half; `docs/renderer-content-security.md`
//! RCS-001-R2, R3, R7, R9, R18).
//!
//! [`RichDocumentDto`] mirrors `omnifrons_domain::rich_text::RichDocument`
//! node for node and adds nothing: a closed set of blocks, inlines and
//! targets, each internally tagged by `kind` like the rest of the wire,
//! none of which can carry markup, an attribute, a style or a script. A
//! string in it is text the renderer shows as text. A removed target
//! carries no address, because the domain kept none. Raw HTML is in it
//! only as code holding its source as written: a `code-block` of language
//! `html` for an HTML block, a `code` inline for each tag, comment or
//! similar; nothing was removed, so nothing is counted.
//!
//! The conversion recurses once per level of the source tree, and a
//! `RichDocument` is never deeper than `rich_text::MAX_NESTING`: the core
//! refuses one that is (`RichDocument::new`), so neither building nor
//! serializing a DTO recurses past that bound.

use omnifrons_domain::rich_text::{Alignment, Block, Inline, RichDocument, Target};
use serde::Serialize;

/// [`RichDocument`], as it crosses IPC: its blocks in reading order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RichDocumentDto {
    pub blocks: Vec<RichBlockDto>,
}

/// One block of a [`RichDocumentDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum RichBlockDto {
    Heading {
        level: u8,
        inlines: Vec<RichInlineDto>,
    },
    Paragraph {
        inlines: Vec<RichInlineDto>,
    },
    /// `start` is the first item's number, `null` for an unordered list.
    List {
        start: Option<u64>,
        items: Vec<Vec<RichBlockDto>>,
    },
    BlockQuote {
        blocks: Vec<RichBlockDto>,
    },
    /// `language` is the fence's info string, shown as text, never used
    /// as a name, or `html` for a raw HTML block; `text` may hold
    /// newlines.
    CodeBlock {
        language: Option<String>,
        text: String,
    },
    /// A body row may hold more cells than the header.
    Table {
        alignments: Vec<RichAlignmentDto>,
        header: Vec<Vec<RichInlineDto>>,
        rows: Vec<Vec<Vec<RichInlineDto>>>,
    },
    Rule,
    /// Shown as data, never interpreted; may hold newlines.
    FrontMatter {
        text: String,
    },
}

/// One inline of a [`RichDocumentDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum RichInlineDto {
    Text {
        text: String,
    },
    /// Inline code, or one raw HTML tag, comment or similar as written;
    /// may hold newlines.
    Code {
        text: String,
    },
    Emphasis {
        children: Vec<RichInlineDto>,
    },
    Strong {
        children: Vec<RichInlineDto>,
    },
    SoftBreak,
    HardBreak,
    /// Never an anchor: the renderer shows its text and its address.
    Link {
        children: Vec<RichInlineDto>,
        target: RichTargetDto,
    },
    /// Never fetched: the renderer shows a placeholder.
    Image {
        alt: String,
        target: RichTargetDto,
    },
}

/// Where a link or image points. `removed` carries no address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RichTargetDto {
    Https { address: String },
    Http { address: String },
    Mailto { address: String },
    Relative { address: String },
    Removed,
}

/// A table column's alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RichAlignmentDto {
    None,
    Left,
    Center,
    Right,
}

impl From<&RichDocument> for RichDocumentDto {
    fn from(document: &RichDocument) -> Self {
        Self {
            blocks: blocks(document.blocks()),
        }
    }
}

fn blocks(blocks: &[Block]) -> Vec<RichBlockDto> {
    blocks.iter().map(block).collect()
}

fn block(block: &Block) -> RichBlockDto {
    match block {
        Block::Heading {
            level,
            inlines: content,
        } => RichBlockDto::Heading {
            level: level.get(),
            inlines: inlines(content),
        },
        Block::Paragraph(content) => RichBlockDto::Paragraph {
            inlines: inlines(content),
        },
        Block::List { start, items } => RichBlockDto::List {
            start: *start,
            items: items.iter().map(|item| blocks(item)).collect(),
        },
        Block::BlockQuote(content) => RichBlockDto::BlockQuote {
            blocks: blocks(content),
        },
        Block::CodeBlock { language, text } => RichBlockDto::CodeBlock {
            language: language.clone(),
            text: text.clone(),
        },
        Block::Table {
            alignments,
            header,
            rows,
        } => RichBlockDto::Table {
            alignments: alignments.iter().copied().map(alignment).collect(),
            header: cells(header),
            rows: rows.iter().map(|row| cells(row)).collect(),
        },
        Block::Rule => RichBlockDto::Rule,
        Block::FrontMatter(text) => RichBlockDto::FrontMatter { text: text.clone() },
    }
}

fn cells(cells: &[Vec<Inline>]) -> Vec<Vec<RichInlineDto>> {
    cells.iter().map(|cell| inlines(cell)).collect()
}

fn inlines(inlines: &[Inline]) -> Vec<RichInlineDto> {
    inlines.iter().map(inline).collect()
}

fn inline(inline: &Inline) -> RichInlineDto {
    match inline {
        Inline::Text(text) => RichInlineDto::Text { text: text.clone() },
        Inline::Code(text) => RichInlineDto::Code { text: text.clone() },
        Inline::Emphasis(children) => RichInlineDto::Emphasis {
            children: inlines(children),
        },
        Inline::Strong(children) => RichInlineDto::Strong {
            children: inlines(children),
        },
        Inline::SoftBreak => RichInlineDto::SoftBreak,
        Inline::HardBreak => RichInlineDto::HardBreak,
        Inline::Link {
            children,
            target: link_target,
        } => RichInlineDto::Link {
            children: inlines(children),
            target: target(link_target),
        },
        Inline::Image {
            alt,
            target: image_target,
        } => RichInlineDto::Image {
            alt: alt.clone(),
            target: target(image_target),
        },
    }
}

fn target(target: &Target) -> RichTargetDto {
    match target {
        Target::Https(address) => RichTargetDto::Https {
            address: address.clone(),
        },
        Target::Http(address) => RichTargetDto::Http {
            address: address.clone(),
        },
        Target::Mailto(address) => RichTargetDto::Mailto {
            address: address.clone(),
        },
        Target::Relative(address) => RichTargetDto::Relative {
            address: address.clone(),
        },
        Target::Removed => RichTargetDto::Removed,
    }
}

fn alignment(alignment: Alignment) -> RichAlignmentDto {
    match alignment {
        Alignment::None => RichAlignmentDto::None,
        Alignment::Left => RichAlignmentDto::Left,
        Alignment::Center => RichAlignmentDto::Center,
        Alignment::Right => RichAlignmentDto::Right,
    }
}

#[cfg(test)]
mod tests {
    use super::RichDocumentDto;
    use omnifrons_adapters::sanitize_markdown;

    /// The wire JSON `markdown` sanitizes to.
    fn wire(markdown: &str) -> serde_json::Value {
        let document = sanitize_markdown(markdown).expect("within the core's limits");
        serde_json::to_value(RichDocumentDto::from(&document)).expect("serializes")
    }

    fn text(text: &str) -> serde_json::Value {
        serde_json::json!({"kind": "text", "text": text})
    }

    fn paragraph(inlines: serde_json::Value) -> serde_json::Value {
        let mut paragraph = serde_json::json!({"kind": "paragraph"});
        paragraph["inlines"] = inlines;
        paragraph
    }

    fn one_block(block: serde_json::Value) -> serde_json::Value {
        let mut document = serde_json::json!({});
        document["blocks"] = serde_json::Value::Array(vec![block]);
        document
    }

    #[test]
    fn a_heading_carries_its_level_and_inlines() {
        assert_eq!(
            wire("## Title"),
            one_block(
                serde_json::json!({"kind": "heading", "level": 2, "inlines": [text("Title")]})
            )
        );
    }

    #[test]
    fn a_paragraph_carries_its_inlines() {
        assert_eq!(
            wire("hello"),
            one_block(paragraph(serde_json::json!([text("hello")])))
        );
    }

    #[test]
    fn an_unordered_list_has_a_null_start_and_items_of_blocks() {
        assert_eq!(
            wire("- a\n- b"),
            one_block(serde_json::json!({
                "kind": "list",
                "start": null,
                "items": [
                    [paragraph(serde_json::json!([text("a")]))],
                    [paragraph(serde_json::json!([text("b")]))],
                ],
            }))
        );
    }

    #[test]
    fn an_ordered_list_carries_its_start() {
        assert_eq!(
            wire("3. a"),
            one_block(serde_json::json!({
                "kind": "list",
                "start": 3,
                "items": [[paragraph(serde_json::json!([text("a")]))]],
            }))
        );
    }

    #[test]
    fn a_block_quote_carries_its_blocks() {
        assert_eq!(
            wire("> q"),
            one_block(serde_json::json!({
                "kind": "block-quote",
                "blocks": [paragraph(serde_json::json!([text("q")]))],
            }))
        );
    }

    #[test]
    fn a_code_block_carries_its_language_as_text_and_keeps_its_newlines() {
        assert_eq!(
            wire("```rust no_run\nfn a() {}\nfn b() {}\n```"),
            one_block(serde_json::json!({
                "kind": "code-block",
                "language": "rust no_run",
                "text": "fn a() {}\nfn b() {}\n",
            }))
        );
        assert_eq!(
            wire("    indented"),
            one_block(
                serde_json::json!({"kind": "code-block", "language": null, "text": "indented"})
            )
        );
    }

    #[test]
    fn a_table_carries_every_alignment_its_header_and_a_body_row_wider_than_the_header() {
        assert_eq!(
            wire("| a | b | c | d |\n| - | :-: | :- | -: |\n| 1 | 2 | 3 | 4 | 5 |"),
            one_block(serde_json::json!({
                "kind": "table",
                "alignments": ["none", "center", "left", "right"],
                "header": [[text("a")], [text("b")], [text("c")], [text("d")]],
                "rows": [[[text("1")], [text("2")], [text("3")], [text("4")], [text("5")]]],
            }))
        );
    }

    #[test]
    fn a_rule_is_its_kind_alone() {
        assert_eq!(wire("***"), one_block(serde_json::json!({"kind": "rule"})));
    }

    #[test]
    fn front_matter_carries_its_text_with_newlines() {
        assert_eq!(
            wire("---\ntitle: x\ntags: [a]\n---\n"),
            one_block(serde_json::json!({"kind": "front-matter", "text": "title: x\ntags: [a]\n"}))
        );
    }

    #[test]
    fn every_inline_kind_has_its_own_tag() {
        assert_eq!(
            wire("`c` *e* **s** a\nb  \nc"),
            one_block(paragraph(serde_json::json!([
                {"kind": "code", "text": "c"},
                text(" "),
                {"kind": "emphasis", "children": [text("e")]},
                text(" "),
                {"kind": "strong", "children": [text("s")]},
                text(" a"),
                {"kind": "soft-break"},
                text("b"),
                {"kind": "hard-break"},
                text("c"),
            ])))
        );
    }

    #[test]
    fn every_allowed_target_carries_its_address() {
        assert_eq!(
            wire(
                "[s](https://a.example/x) [i](http://b.example/) <c@d.example> [r](docs/e.md) ![alt](https://f.example/g.png)"
            ),
            one_block(paragraph(serde_json::json!([
                {"kind": "link", "children": [text("s")], "target": {"kind": "https", "address": "https://a.example/x"}},
                text(" "),
                {"kind": "link", "children": [text("i")], "target": {"kind": "http", "address": "http://b.example/"}},
                text(" "),
                {"kind": "link", "children": [text("c@d.example")], "target": {"kind": "mailto", "address": "mailto:c@d.example"}},
                text(" "),
                {"kind": "link", "children": [text("r")], "target": {"kind": "relative", "address": "docs/e.md"}},
                text(" "),
                {"kind": "image", "alt": "alt", "target": {"kind": "https", "address": "https://f.example/g.png"}},
            ])))
        );
    }

    /// RCS-001-R7: a removed target is its kind alone, and the address it
    /// replaced appears nowhere in the document.
    #[test]
    fn a_removed_target_carries_no_address_anywhere() {
        let value = wire("[x](javascript:alert(document.cookie)) ![y](data:image/png;base64,AAAA)");
        assert_eq!(
            value,
            one_block(paragraph(serde_json::json!([
                {"kind": "link", "children": [text("x")], "target": {"kind": "removed"}},
                text(" "),
                {"kind": "image", "alt": "y", "target": {"kind": "removed"}},
            ])))
        );
        let serialized = value.to_string();
        for leaked in ["javascript", "document.cookie", "data:", "base64"] {
            assert!(
                !serialized.contains(leaked),
                "{leaked} leaked into {serialized}"
            );
        }
    }

    /// S7, S8: raw HTML crosses the wire as code holding its source as
    /// written -- an HTML block as a `code-block` of language `html`,
    /// indentation and empty lines kept; each inline tag as a `code`
    /// inline, newlines kept -- and no count rides beside it.
    #[test]
    fn raw_html_crosses_as_code_holding_its_source() {
        assert_eq!(
            wire("<div onclick=\"x()\">\n  <script>alert(1)</script>\n\n</div>\n"),
            serde_json::json!({"blocks": [
                {
                    "kind": "code-block",
                    "language": "html",
                    "text": "<div onclick=\"x()\">\n  <script>alert(1)</script>\n",
                },
                {"kind": "code-block", "language": "html", "text": "</div>\n"},
            ]})
        );
        assert_eq!(
            wire("a <b\nonclick=\"x()\">bold</b>"),
            one_block(paragraph(serde_json::json!([
                text("a "),
                {"kind": "code", "text": "<b\nonclick=\"x()\">"},
                text("bold"),
                {"kind": "code", "text": "</b>"},
            ])))
        );
    }

    /// The deepest document the core admits converts and serializes; one
    /// level deeper never reaches the conversion at all.
    #[test]
    fn the_deepest_document_the_core_admits_converts_and_one_deeper_does_not_exist() {
        let deepest = (1..=64)
            .rev()
            .find(|quotes| sanitize_markdown(&format!("{}x", "> ".repeat(*quotes))).is_some())
            .expect("some depth is admitted");
        let value = wire(&format!("{}x", "> ".repeat(deepest)));
        let mut node = &value["blocks"][0];
        for _ in 1..deepest {
            assert_eq!(node["kind"], "block-quote");
            node = &node["blocks"][0];
        }
        assert_eq!(node["blocks"][0], paragraph(serde_json::json!([text("x")])));
        assert!(sanitize_markdown(&format!("{}x", "> ".repeat(deepest + 1))).is_none());
    }
}
