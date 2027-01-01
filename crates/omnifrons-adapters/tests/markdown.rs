//! `sanitize_markdown` turns an agent's untrusted Markdown into the
//! domain's rich-text tree (ADR-0002 remediation RM-1, S7;
//! `docs/renderer-content-security.md` RCS-001-R2, R3, R7, R9, R18).
//!
//! Every test goes through `sanitize_markdown` and reads the tree it
//! returns. A word "survives" when it appears in the tree's reading
//! order: every text, inline code, alt text, code block (its info string
//! included) and front matter, in document order, but never a link or
//! image address.

use std::thread;

use omnifrons_adapters::sanitize_markdown;
use omnifrons_domain::rich_text::{
    Alignment, Block, HeadingLevel, Inline, MAX_INPUT_BYTES, MAX_NESTING, MAX_NODES, RichDocument,
    Target, is_stripped_control,
};

fn sanitize(markdown: &str) -> RichDocument {
    sanitize_markdown(markdown).unwrap_or_else(|| panic!("expected a document for {markdown:?}"))
}

fn text(s: &str) -> Inline {
    Inline::Text(s.to_string())
}

fn paragraph(inlines: Vec<Inline>) -> Block {
    Block::Paragraph(inlines)
}

fn plain(s: &str) -> Block {
    paragraph(vec![text(s)])
}

fn heading(level: u8, inlines: Vec<Inline>) -> Block {
    Block::Heading {
        level: HeadingLevel::new(level).expect("1-6"),
        inlines,
    }
}

fn link(children: Vec<Inline>, target: Target) -> Inline {
    Inline::Link { children, target }
}

fn https(url: &str) -> Target {
    Target::Https(url.to_string())
}

/// Every string a reader sees, in reading order, separated by spaces.
fn reading_text(doc: &RichDocument) -> String {
    let mut out = String::new();
    for block in doc.blocks() {
        block_text(block, &mut out);
    }
    out
}

fn block_text(block: &Block, out: &mut String) {
    match block {
        Block::Heading { inlines, .. } | Block::Paragraph(inlines) => inlines_text(inlines, out),
        Block::List { items, .. } => {
            for item in items {
                for block in item {
                    block_text(block, out);
                }
            }
        }
        Block::BlockQuote(blocks) => {
            for block in blocks {
                block_text(block, out);
            }
        }
        Block::CodeBlock { language, text } => {
            if let Some(language) = language {
                out.push(' ');
                out.push_str(language);
            }
            out.push(' ');
            out.push_str(text);
        }
        Block::FrontMatter(text) => {
            out.push(' ');
            out.push_str(text);
        }
        Block::Table { header, rows, .. } => {
            for cell in header.iter().chain(rows.iter().flatten()) {
                inlines_text(cell, out);
            }
        }
        Block::Rule => {}
    }
}

fn inlines_text(inlines: &[Inline], out: &mut String) {
    for inline in inlines {
        match inline {
            Inline::Text(s) | Inline::Code(s) | Inline::Image { alt: s, .. } => {
                out.push(' ');
                out.push_str(s);
            }
            Inline::Emphasis(children)
            | Inline::Strong(children)
            | Inline::Link { children, .. } => inlines_text(children, out),
            Inline::SoftBreak | Inline::HardBreak => out.push(' '),
        }
    }
}

/// The alphanumeric words of `s`, in order.
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn assert_words(doc: &RichDocument, expected: &[&str]) {
    assert_eq!(words(&reading_text(doc)), expected, "{doc:#?}");
}

/// Every link and image target, in reading order.
fn targets(doc: &RichDocument) -> Vec<Target> {
    fn from_inlines(inlines: &[Inline], out: &mut Vec<Target>) {
        for inline in inlines {
            match inline {
                Inline::Link { children, target } => {
                    out.push(target.clone());
                    from_inlines(children, out);
                }
                Inline::Image { target, .. } => out.push(target.clone()),
                Inline::Emphasis(children) | Inline::Strong(children) => {
                    from_inlines(children, out);
                }
                _ => {}
            }
        }
    }
    fn from_block(block: &Block, out: &mut Vec<Target>) {
        match block {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                from_inlines(inlines, out);
            }
            Block::List { items, .. } => items.iter().flatten().for_each(|b| from_block(b, out)),
            Block::BlockQuote(blocks) => blocks.iter().for_each(|b| from_block(b, out)),
            Block::Table { header, rows, .. } => header
                .iter()
                .chain(rows.iter().flatten())
                .for_each(|cell| from_inlines(cell, out)),
            Block::CodeBlock { .. } | Block::Rule | Block::FrontMatter(_) => {}
        }
    }
    let mut out = Vec::new();
    for block in doc.blocks() {
        from_block(block, &mut out);
    }
    out
}

/// Every string the tree holds, addresses and languages included, each
/// paired with whether it may hold a newline.
fn all_strings(doc: &RichDocument) -> Vec<(String, bool)> {
    fn target_string(target: &Target, out: &mut Vec<(String, bool)>) {
        match target {
            Target::Https(s) | Target::Http(s) | Target::Mailto(s) | Target::Relative(s) => {
                out.push((s.clone(), false));
            }
            Target::Removed => {}
        }
    }
    fn from_inlines(inlines: &[Inline], out: &mut Vec<(String, bool)>) {
        for inline in inlines {
            match inline {
                Inline::Text(s) => out.push((s.clone(), false)),
                Inline::Code(s) => out.push((s.clone(), true)),
                Inline::Image { alt, target } => {
                    out.push((alt.clone(), false));
                    target_string(target, out);
                }
                Inline::Link { children, target } => {
                    from_inlines(children, out);
                    target_string(target, out);
                }
                Inline::Emphasis(children) | Inline::Strong(children) => {
                    from_inlines(children, out);
                }
                Inline::SoftBreak | Inline::HardBreak => {}
            }
        }
    }
    fn from_block(block: &Block, out: &mut Vec<(String, bool)>) {
        match block {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                from_inlines(inlines, out);
            }
            Block::List { items, .. } => items.iter().flatten().for_each(|b| from_block(b, out)),
            Block::BlockQuote(blocks) => blocks.iter().for_each(|b| from_block(b, out)),
            Block::Table { header, rows, .. } => header
                .iter()
                .chain(rows.iter().flatten())
                .for_each(|cell| from_inlines(cell, out)),
            Block::CodeBlock { language, text } => {
                if let Some(language) = language {
                    out.push((language.clone(), false));
                }
                out.push((text.clone(), true));
            }
            Block::FrontMatter(text) => out.push((text.clone(), true)),
            Block::Rule => {}
        }
    }
    let mut out = Vec::new();
    for block in doc.blocks() {
        from_block(block, &mut out);
    }
    out
}

fn assert_no_control_characters(doc: &RichDocument) {
    for (s, multiline) in all_strings(doc) {
        for c in s.chars() {
            assert!(
                !is_stripped_control(c) || (multiline && c == '\n'),
                "{c:?} survived in {s:?}"
            );
        }
    }
}

/// The deepest node in the tree, counted the way `RichDocument::new`
/// documents: a top-level block at depth 1; every block, inline, list
/// item, table row and table cell one level below what holds it.
fn depth(doc: &RichDocument) -> usize {
    fn inlines_depth(inlines: &[Inline], at: usize) -> usize {
        inlines
            .iter()
            .map(|inline| match inline {
                Inline::Emphasis(c) | Inline::Strong(c) | Inline::Link { children: c, .. } => {
                    inlines_depth(c, at + 1).max(at)
                }
                _ => at,
            })
            .max()
            .unwrap_or(at - 1)
    }
    fn block_depth(block: &Block, at: usize) -> usize {
        match block {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => {
                inlines_depth(inlines, at + 1).max(at)
            }
            Block::List { items, .. } => items
                .iter()
                .map(|item| {
                    item.iter()
                        .map(|b| block_depth(b, at + 2))
                        .max()
                        .unwrap_or(at + 1)
                })
                .max()
                .unwrap_or(at),
            Block::BlockQuote(blocks) => blocks
                .iter()
                .map(|b| block_depth(b, at + 1))
                .max()
                .unwrap_or(at),
            Block::Table { header, rows, .. } => std::iter::once(header)
                .chain(rows.iter())
                .map(|row| {
                    row.iter()
                        .map(|cell| inlines_depth(cell, at + 3).max(at + 2))
                        .max()
                        .unwrap_or(at + 1)
                })
                .max()
                .unwrap_or(at),
            Block::CodeBlock { .. } | Block::Rule | Block::FrontMatter(_) => at,
        }
    }
    doc.blocks()
        .iter()
        .map(|b| block_depth(b, 1))
        .max()
        .unwrap_or(0)
}

fn node_count(doc: &RichDocument) -> usize {
    fn inlines_count(inlines: &[Inline]) -> usize {
        inlines
            .iter()
            .map(|inline| match inline {
                Inline::Emphasis(c) | Inline::Strong(c) | Inline::Link { children: c, .. } => {
                    1 + inlines_count(c)
                }
                _ => 1,
            })
            .sum()
    }
    fn block_count(block: &Block) -> usize {
        1 + match block {
            Block::Heading { inlines, .. } | Block::Paragraph(inlines) => inlines_count(inlines),
            Block::List { items, .. } => items
                .iter()
                .map(|item| 1 + item.iter().map(block_count).sum::<usize>())
                .sum(),
            Block::BlockQuote(blocks) => blocks.iter().map(block_count).sum(),
            Block::Table { header, rows, .. } => std::iter::once(header)
                .chain(rows.iter())
                .map(|row| 1 + row.iter().map(|c| 1 + inlines_count(c)).sum::<usize>())
                .sum(),
            Block::CodeBlock { .. } | Block::Rule | Block::FrontMatter(_) => 0,
        }
    }
    doc.blocks().iter().map(block_count).sum()
}

/// One `- x` list line per indent level in `levels`, two spaces a level.
fn list_lines(levels: impl Iterator<Item = usize>) -> String {
    let mut out = String::new();
    for level in levels {
        out.push_str(&"  ".repeat(level));
        out.push_str("- x\n");
    }
    out
}

// ---- Allowed structure -------------------------------------------------

#[test]
fn every_allowed_block_and_inline_nests() {
    let doc = sanitize(concat!(
        "# Title *em* **strong** `code`\n",
        "\n",
        "> Quoted [a *link*](https://example.com/p) and ![alt *text*](https://example.com/i.png)\n",
        ">\n",
        "> - one\n",
        "> - two **bold *both***\n",
        ">\n",
        ">   ```rust\n",
        ">   fn main() {}\n",
        ">   ```\n",
        "\n",
        "***\n",
    ));
    assert_eq!(
        doc.blocks(),
        &[
            heading(
                1,
                vec![
                    text("Title "),
                    Inline::Emphasis(vec![text("em")]),
                    text(" "),
                    Inline::Strong(vec![text("strong")]),
                    text(" "),
                    Inline::Code("code".into()),
                ]
            ),
            Block::BlockQuote(vec![
                paragraph(vec![
                    text("Quoted "),
                    link(
                        vec![text("a "), Inline::Emphasis(vec![text("link")])],
                        https("https://example.com/p")
                    ),
                    text(" and "),
                    Inline::Image {
                        alt: "alt text".into(),
                        target: https("https://example.com/i.png"),
                    },
                ]),
                Block::List {
                    start: None,
                    items: vec![
                        vec![plain("one")],
                        vec![
                            paragraph(vec![
                                text("two "),
                                Inline::Strong(vec![
                                    text("bold "),
                                    Inline::Emphasis(vec![text("both")]),
                                ]),
                            ]),
                            Block::CodeBlock {
                                language: Some("rust".into()),
                                text: "fn main() {}\n".into(),
                            },
                        ],
                    ],
                },
            ]),
            Block::Rule,
        ]
    );
}

#[test]
fn every_heading_level_and_setext_headings() {
    let doc = sanitize("# a\n## b\n### c\n#### d\n##### e\n###### f\n####### g\n\nh\n=\n\ni\n-\n");
    assert_eq!(
        doc.blocks(),
        &[
            heading(1, vec![text("a")]),
            heading(2, vec![text("b")]),
            heading(3, vec![text("c")]),
            heading(4, vec![text("d")]),
            heading(5, vec![text("e")]),
            heading(6, vec![text("f")]),
            plain("####### g"),
            heading(1, vec![text("h")]),
            heading(2, vec![text("i")]),
        ]
    );
}

#[test]
fn ordered_lists_keep_their_start_and_nested_lists_nest() {
    let doc = sanitize("7. seven\n8. eight\n\n---\n\n0. zero\n\n---\n\n- a\n  - b\n    1. c\n");
    assert_eq!(
        doc.blocks(),
        &[
            Block::List {
                start: Some(7),
                items: vec![vec![plain("seven")], vec![plain("eight")]],
            },
            Block::Rule,
            Block::List {
                start: Some(0),
                items: vec![vec![plain("zero")]],
            },
            Block::Rule,
            Block::List {
                start: None,
                items: vec![vec![
                    plain("a"),
                    Block::List {
                        start: None,
                        items: vec![vec![
                            plain("b"),
                            Block::List {
                                start: Some(1),
                                items: vec![vec![plain("c")]],
                            },
                        ]],
                    },
                ]],
            },
        ]
    );
}

#[test]
fn tables_keep_every_alignment() {
    let doc = sanitize("| a | b | c | d |\n|---|:--|:-:|--:|\n| 1 | *2* | `3` | 4 |\n| 5 |\n");
    assert_eq!(
        doc.blocks(),
        &[Block::Table {
            alignments: vec![
                Alignment::None,
                Alignment::Left,
                Alignment::Center,
                Alignment::Right
            ],
            header: vec![
                vec![text("a")],
                vec![text("b")],
                vec![text("c")],
                vec![text("d")]
            ],
            rows: vec![
                vec![
                    vec![text("1")],
                    vec![Inline::Emphasis(vec![text("2")])],
                    vec![Inline::Code("3".into())],
                    vec![text("4")],
                ],
                vec![vec![text("5")], vec![], vec![], vec![]],
            ],
        }]
    );
}

#[test]
fn table_cells_past_the_header_keep_their_words() {
    let doc = sanitize("| a | b |\n|---|---|\n| c | d | e **f** | g |\n");
    let Block::Table { rows, .. } = &doc.blocks()[0] else {
        panic!("{doc:#?}");
    };
    assert_eq!(rows[0].len(), 3, "{doc:#?}");
    assert_eq!(rows[0][2], vec![text("e **f** | g")]);
    assert_words(&doc, &["a", "b", "c", "d", "e", "f", "g"]);
}

#[test]
fn hard_and_soft_breaks() {
    let doc = sanitize("a  \nb\\\nc\nd");
    assert_eq!(
        doc.blocks(),
        &[paragraph(vec![
            text("a"),
            Inline::HardBreak,
            text("b"),
            Inline::HardBreak,
            text("c"),
            Inline::SoftBreak,
            text("d"),
        ])]
    );
}

#[test]
fn every_line_ending_is_a_line_ending() {
    let doc = sanitize("a\r\nb\rc\nd");
    assert_eq!(
        doc.blocks(),
        &[paragraph(vec![
            text("a"),
            Inline::SoftBreak,
            text("b"),
            Inline::SoftBreak,
            text("c"),
            Inline::SoftBreak,
            text("d"),
        ])]
    );
    // pulldown-cmark 0.13.6 alone drops `after` here.
    let doc = sanitize("    code\n\n\rafter");
    assert_eq!(
        doc.blocks(),
        &[
            Block::CodeBlock {
                language: None,
                text: "code\n".into(),
            },
            plain("after"),
        ]
    );
}

#[test]
fn code_blocks_keep_tabs_newlines_and_their_whole_info_string() {
    let doc =
        sanitize("```rust ignore\nfn a() {\n\tb();\n}\n```\n\n~~~\nplain\n~~~\n\n    indented\n");
    assert_eq!(
        doc.blocks(),
        &[
            Block::CodeBlock {
                language: Some("rust ignore".into()),
                text: "fn a() {\n\tb();\n}\n".into(),
            },
            Block::CodeBlock {
                language: None,
                text: "plain\n".into(),
            },
            Block::CodeBlock {
                language: None,
                text: "indented\n".into(),
            },
        ]
    );
}

#[test]
fn front_matter_is_data_only_at_the_start_of_the_text() {
    let doc = sanitize("---\ntitle: **x**\n<b>y</b>\n---\n# H\n");
    assert_eq!(
        doc.blocks(),
        &[
            Block::FrontMatter("title: **x**\n<b>y</b>\n".into()),
            heading(1, vec![text("H")]),
        ]
    );

    let later = sanitize("para\n\n---\nkey: value\n---\n");
    assert!(
        !later
            .blocks()
            .iter()
            .any(|b| matches!(b, Block::FrontMatter(_))),
        "{later:#?}"
    );
    assert_words(&later, &["para", "key", "value"]);

    let indented = sanitize("\n---\nkey: value\n---\n");
    assert!(
        !indented
            .blocks()
            .iter()
            .any(|b| matches!(b, Block::FrontMatter(_))),
        "{indented:#?}"
    );
    assert_words(&indented, &["key", "value"]);
}

#[test]
fn markup_outside_the_allowlist_stays_literal_text() {
    for (markdown, expected) in [
        ("~~gone~~ and ~one~", "~~gone~~ and ~one~"),
        ("$x^2$ and $$y$$", "$x^2$ and $$y$$"),
        ("H~2~O and x^2^", "H~2~O and x^2^"),
        ("[[Wiki Page]]", "[[Wiki Page]]"),
        ("a -- b \"c\" ...", "a -- b \"c\" ..."),
        ("# Head {#id .class}", "Head {#id .class}"),
    ] {
        let doc = sanitize(markdown);
        assert_eq!(reading_text(&doc).trim(), expected, "{doc:#?}");
    }

    let footnote = sanitize("Note[^1].\n\n[^1]: The note.\n");
    assert_eq!(
        footnote.blocks(),
        &[plain("Note[^1]."), plain("[^1]: The note.")]
    );

    let tasks = sanitize("- [ ] todo\n- [x] done\n");
    assert_eq!(
        tasks.blocks(),
        &[Block::List {
            start: None,
            items: vec![vec![plain("[ ] todo")], vec![plain("[x] done")]],
        }]
    );

    let quote = sanitize("> [!NOTE]\n> body\n");
    assert_eq!(
        quote.blocks(),
        &[Block::BlockQuote(vec![paragraph(vec![
            text("[!NOTE]"),
            Inline::SoftBreak,
            text("body"),
        ])])]
    );

    let definition = sanitize("Term\n: Definition\n");
    assert_eq!(
        definition.blocks(),
        &[paragraph(vec![
            text("Term"),
            Inline::SoftBreak,
            text(": Definition")
        ])]
    );
}

// ---- Raw HTML ------------------------------------------------------------

// ---- Targets -------------------------------------------------------------

#[test]
fn link_and_image_targets_are_classified() {
    for (markdown, expected) in [
        ("[x](https://example.com)", https("https://example.com")),
        ("[x](HTTPS://Example.com)", https("HTTPS://Example.com")),
        (
            "[x](http://example.com)",
            Target::Http("http://example.com".into()),
        ),
        (
            "[x](mailto:a@example.com)",
            Target::Mailto("mailto:a@example.com".into()),
        ),
        ("[x](docs/a.md)", Target::Relative("docs/a.md".into())),
        ("[x](#top)", Target::Relative("#top".into())),
        ("[x]()", Target::Relative(String::new())),
        ("[x](<>)", Target::Relative(String::new())),
        ("[x](<a b.md>)", Target::Relative("a b.md".into())),
        ("[x](<  https://example.com>)", https("https://example.com")),
        (
            "[x](https://example.com/a%20b)",
            https("https://example.com/a%20b"),
        ),
        (
            "[x][r]\n\n[r]: https://example.com/ref",
            https("https://example.com/ref"),
        ),
        (
            "[r]\n\n[r]: http://example.com/s",
            Target::Http("http://example.com/s".into()),
        ),
        (
            "![x](https://example.com/i.png)",
            https("https://example.com/i.png"),
        ),
        ("![x](img/a.png)", Target::Relative("img/a.png".into())),
        (
            "[x](https://ex&#x200B;ample.com)",
            https("https://example.com"),
        ),
    ] {
        assert_eq!(targets(&sanitize(markdown)), vec![expected], "{markdown:?}");
    }
}

#[test]
fn removed_targets_keep_no_trace_of_their_address() {
    for markdown in [
        "[x](javascript:zzqv(1))",
        "[x](JaVaScRiPt:zzqv(1))",
        "[x](<   javascript:zzqv(1)>)",
        "[x](<java\tscript:zzqv(1)>)",
        "[x](java&#10;script:zzqv(1))",
        "[x](java&#13;script:zzqv(1))",
        "[x](java&#x1;script:zzqv(1))",
        "[x](java&#x200B;script:zzqv(1))",
        "[x](&#106;avascript:zzqv(1))",
        "[x](&#x6A;avascript&#58;zzqv(1))",
        "[x](%6Aavascript:zzqv(1))",
        "[x](data:text/html;base64,zzqv)",
        "[x](blob:https://zzqv.example/1)",
        "[x](vbscript:zzqv)",
        "[x](file:///etc/zzqv)",
        "[x](C:\\Users\\zzqv)",
        "[x](//zzqv.example/a)",
        "[x](<\\\\\\\\zzqv.example\\\\share>)",
        "[x](ftp://zzqv.example)",
        "[x][r]\n\n[r]: javascript:zzqv(1)",
        "[r]\n\n[r]: data:zzqv",
        "![x](data:image/png;base64,zzqv)",
        "![x](javascript:zzqv)",
        "<javascript:zzqv(1)>",
        "<VBSCRIPT:zzqv>",
        "<file:///zzqv>",
    ] {
        let doc = sanitize(markdown);
        assert_eq!(
            targets(&doc),
            vec![Target::Removed],
            "{markdown:?}: {doc:#?}"
        );
        let rendered = format!("{doc:?}");
        assert!(
            !rendered.contains("zzqv"),
            "{markdown:?} left its address: {rendered}"
        );
        assert!(
            !rendered.to_lowercase().contains("script:"),
            "{markdown:?}: {rendered}"
        );
    }
}

#[test]
fn autolinks_show_their_address_only_when_it_is_kept() {
    let doc = sanitize("<https://example.com/a> <a@example.com> <javascript:alert(1)>");
    assert_eq!(
        doc.blocks(),
        &[paragraph(vec![
            link(
                vec![text("https://example.com/a")],
                https("https://example.com/a")
            ),
            text(" "),
            link(
                vec![text("a@example.com")],
                Target::Mailto("mailto:a@example.com".into())
            ),
            text(" "),
            link(vec![], Target::Removed),
        ])]
    );
}

#[test]
fn removed_links_keep_their_own_text() {
    let doc = sanitize("see [the *docs*](javascript:alert(1)) now");
    assert_eq!(
        doc.blocks(),
        &[paragraph(vec![
            text("see "),
            link(
                vec![text("the "), Inline::Emphasis(vec![text("docs")])],
                Target::Removed
            ),
            text(" now"),
        ])]
    );
}

// ---- Control and format characters ----------------------------------------

#[test]
fn control_and_format_characters_are_stripped_everywhere() {
    let hostile = "\u{0}\u{7}\u{1b}\u{7f}\u{85}\u{9b}\u{200b}\u{200c}\u{200d}\u{200e}\u{200f}\u{202a}\u{202e}\u{2066}\u{2069}\u{2028}\u{2029}";
    let markdown = format!(
        concat!(
            "---\nkey{h}: v{h}\tz\n---\n",
            "# Ti{h}tle\n\n",
            "te{h}xt `co{h}de` ![al{h}t](<https://ex{h}ample.com/i{h}.png>) ",
            "[li{h}nk](<docs/{h}a.md>)\n\n",
            "```ru{h}st\nfn{h}\tx\n```\n\n",
            "<div>ht{h}ml</div>\n",
        ),
        h = hostile
    );
    let doc = sanitize(&markdown);
    assert_no_control_characters(&doc);
    assert_eq!(
        doc.blocks(),
        &[
            Block::FrontMatter("key: v\tz\n".into()),
            heading(1, vec![text("Title")]),
            paragraph(vec![
                text("text "),
                Inline::Code("code".into()),
                text(" "),
                Inline::Image {
                    alt: "alt".into(),
                    target: https("https://example.com/i.png"),
                },
                text(" "),
                link(vec![text("link")], Target::Relative("docs/a.md".into())),
            ]),
            Block::CodeBlock {
                language: Some("rust".into()),
                text: "fn\tx\n".into(),
            },
            html("<div>html</div>\n"),
        ]
    );

    // A bare destination holding an ASCII control is no link at all: it
    // stays inert text, and the control is still stripped.
    let bare = sanitize("[x](java\u{0}script:alert(1))");
    assert!(targets(&bare).is_empty());
    assert_eq!(bare.blocks(), &[plain("[x](javascript:alert(1))")]);
}

// ---- Limits ----------------------------------------------------------------

#[test]
fn input_is_refused_one_byte_past_the_limit() {
    assert_eq!(MAX_INPUT_BYTES, 256 * 1024);
    let at = "a".repeat(MAX_INPUT_BYTES);
    assert!(sanitize_markdown(&at).is_some());
    let over = "a".repeat(MAX_INPUT_BYTES + 1);
    assert!(sanitize_markdown(&over).is_none());
    // Bytes, not characters: 'é' is two.
    let wide = "é".repeat(MAX_INPUT_BYTES / 2) + "a";
    assert!(sanitize_markdown(&wide).is_none());
}

#[test]
fn nesting_is_refused_one_level_past_the_limit() {
    assert_eq!(MAX_NESTING, 32);
    // Quotes, then the paragraph, then its text.
    let quotes = |n: usize| format!("{} x", ">".repeat(n));
    let at = sanitize(&quotes(30));
    assert_eq!(depth(&at), 32);
    assert!(sanitize_markdown(&quotes(31)).is_none());

    // Each list adds the list and its item.
    let lists = |n: usize| list_lines(0..n);
    let at = sanitize(&lists(15));
    assert_eq!(depth(&at), 32);
    assert!(sanitize_markdown(&lists(16)).is_none());

    // The paragraph, the link, each emphasis and the text.
    let emphasis = |n: usize| {
        let open: String = (0..n)
            .map(|i| if i % 2 == 0 { "*a " } else { "_a " })
            .collect();
        let close: String = (0..n)
            .rev()
            .map(|i| if i % 2 == 0 { " a*" } else { " a_" })
            .collect();
        format!("[{open}x{close}](https://example.com)")
    };
    let at = sanitize(&emphasis(29));
    assert_eq!(depth(&at), 32, "{at:#?}");
    assert!(sanitize_markdown(&emphasis(30)).is_none());

    // A table, its row, its cell and the cell's text under 28 quotes.
    let table = |n: usize| {
        let prefix = "> ".repeat(n);
        format!("{prefix}| a |\n{prefix}|---|\n{prefix}| b |\n")
    };
    let at = sanitize(&table(28));
    assert_eq!(depth(&at), 32);
    assert!(sanitize_markdown(&table(29)).is_none());
}

#[test]
fn node_count_is_refused_one_past_the_limit() {
    assert_eq!(MAX_NODES, 20_000);
    let at = sanitize(&"***\n".repeat(MAX_NODES));
    assert_eq!(node_count(&at), MAX_NODES);
    assert!(sanitize_markdown(&"***\n".repeat(MAX_NODES + 1)).is_none());
    // A paragraph of lines: the paragraph, every line and every soft break.
    let lines = |n: usize| vec!["a"; n].join("\n");
    let at = sanitize(&lines(MAX_NODES / 2));
    assert_eq!(node_count(&at), MAX_NODES);
    assert!(sanitize_markdown(&format!("{}\n\n***", lines(MAX_NODES / 2))).is_none());
}

/// Hostile inputs at and far past every bound, each sanitized, cloned,
/// compared, formatted and dropped on a thread with a 256 KiB stack.
#[test]
fn deep_nesting_is_bounded_on_a_small_stack() {
    let worker = thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let budget = MAX_INPUT_BYTES;
            let inputs = [
                ">".repeat(budget),
                "> ".repeat(budget / 2),
                "- ".repeat(budget / 2),
                "1. ".repeat(budget / 3),
                list_lines((0..2000).map(|level| level % 120)),
                "*a _a ".repeat(budget / 6),
                "*".repeat(budget),
                "[".repeat(budget),
                "[a](".repeat(budget / 4),
                "![".repeat(budget / 2),
                "`".repeat(budget),
                "<div>".repeat(budget / 5),
                "<!--".repeat(budget / 4),
                "| a ".repeat(budget / 8) + "\n" + &"|---".repeat(budget / 8 - 1),
                "\\\n".repeat(budget / 2),
                "&amp;".repeat(budget / 5),
                format!("{}x{}", "*a _a ".repeat(40), " a_ a*".repeat(40)),
                format!("{} x", ">".repeat(30)),
            ];
            for input in &inputs {
                assert!(input.len() <= budget, "input too long: {}", input.len());
                if let Some(doc) = sanitize_markdown(input) {
                    assert!(depth(&doc) <= MAX_NESTING);
                    assert!(node_count(&doc) <= MAX_NODES);
                    let copy = doc.clone();
                    assert_eq!(copy, doc);
                    let _ = format!("{copy:#?}");
                    drop(copy);
                    drop(doc);
                }
            }
        })
        .expect("spawn");
    worker.join().expect("no stack overflow");
}

// ---- Property-style hostile corpus -----------------------------------------

/// A small deterministic xorshift generator: the corpus is the same on
/// every run and every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        let len = u64::try_from(items.len()).expect("small");
        items[usize::try_from(self.next() % len).expect("small")]
    }
}

/// Fragments that never hide a word: no unit here holds a word of the
/// form `w<digits>x`, and every tag, comment and address is a whole unit.
const FRAGMENTS: &[&str] = &[
    " ",
    "  ",
    "\n",
    "\n\n",
    "\t",
    "    ",
    "*",
    "**",
    "_",
    "__",
    "`",
    "``",
    "```\n",
    "~~",
    "~",
    "$",
    "$$",
    "# ",
    "## ",
    "> ",
    "- ",
    "+ ",
    "1. ",
    "3) ",
    "[ ] ",
    "[x] ",
    "---\n",
    "***\n",
    "|",
    "|---|",
    "|:-:|",
    "\\",
    "\\\n",
    "  \n",
    "&amp;",
    "&lt;",
    "&#x202e;",
    "&#0;",
    "&#10;",
    "< ",
    " >",
    "\"",
    "'",
    "(",
    ")",
    "[",
    "![",
    "](https://a.example/p)",
    "](http://a.example)",
    "](mailto:a@b.example)",
    "](rel/p.md)",
    "](javascript:alert(1))",
    "](JAVASCRIPT:alert(1))",
    "](data:text/html,q)",
    "](//evil.example)",
    "](<java\tscript:q>)",
    "](&#106;avascript:q)",
    "](vbscript:q)",
    "](file:///q)",
    "<div>",
    "</div>",
    "<div onclick=\"q()\">",
    "<span style=\"q\">",
    "</span>",
    "<b>",
    "</b>",
    "<script>",
    "</script>",
    "<style>",
    "</style>",
    "<iframe src=\"q\">",
    "</iframe>",
    "<form action=\"q\">",
    "<input value=\"q\">",
    "</form>",
    "<object data=\"q\">",
    "<svg onload=\"q()\">",
    "</svg>",
    "<!-- c -->",
    "<br/>",
    "<img src=q onerror=q()>",
    "<![CDATA[",
    "]]>",
    "<https://a.example>",
    "<javascript:q>",
    "<a@b.example>",
    "\u{0}",
    "\u{1b}",
    "\r",
    "\u{7f}",
    "\u{85}",
    "\u{200b}",
    "\u{200d}",
    "\u{200f}",
    "\u{202e}",
    "\u{2066}",
    "\u{2028}",
    "\u{2029}",
    "é",
    "日本",
    "\n| h | h |\n|---|:-:|\n",
    "\n| h |\n|--:|\n",
    " | ",
    "|\n",
];

/// The `w<digits>x` words of `s`, in order.
fn marked_words(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'w' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b'x' {
                found.push(s[i..=j].to_string());
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    found
}

fn check_targets(doc: &RichDocument) {
    for target in targets(doc) {
        match &target {
            Target::Https(url)
            | Target::Http(url)
            | Target::Mailto(url)
            | Target::Relative(url) => {
                assert_eq!(Target::from_address(url), target, "{doc:#?}");
                let lower = url.to_lowercase();
                for scheme in ["javascript:", "data:", "vbscript:", "file:", "blob:"] {
                    assert!(!lower.starts_with(scheme), "{url:?}");
                }
                if let Target::Relative(url) = &target {
                    let head = url.split(['/', '?', '#']).next().unwrap_or_default();
                    assert!(!url.starts_with("//") && !head.contains(':'), "{url:?}");
                }
            }
            Target::Removed => {}
        }
    }
}

#[test]
fn hostile_fragments_never_break_the_invariants() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let (mut documents, mut words_seen, mut with_html, mut with_removed, mut with_table) =
        (0, 0, 0, 0, 0);
    for case in 0..6000 {
        let mut markdown = String::new();
        let mut expected = Vec::new();
        let length = 1 + rng.next() % 60;
        for _ in 0..length {
            if rng.next().is_multiple_of(3) {
                let word = format!("w{}x", expected.len());
                markdown.push_str(&word);
                expected.push(word);
            } else {
                markdown.push_str(rng.pick(FRAGMENTS));
            }
        }
        let Some(doc) = sanitize_markdown(&markdown) else {
            panic!("case {case}: a short input was refused: {markdown:?}");
        };
        documents += 1;
        words_seen += expected.len();
        with_html += usize::from(reading_text(&doc).contains('<'));
        with_removed += usize::from(targets(&doc).contains(&Target::Removed));
        with_table += usize::from(
            doc.blocks()
                .iter()
                .any(|b| matches!(b, Block::Table { .. })),
        );
        assert!(depth(&doc) <= MAX_NESTING, "case {case}");
        assert!(node_count(&doc) <= MAX_NODES, "case {case}");
        assert_no_control_characters(&doc);
        check_targets(&doc);
        assert_eq!(
            marked_words(&reading_text(&doc)),
            expected,
            "case {case}: {markdown:?}\n{doc:#?}"
        );
    }
    // The corpus reaches what it is meant to: raw HTML, removed targets
    // and tables (whose cells past the header keep their words).
    assert_eq!(documents, 6000);
    assert!(words_seen > 20_000, "{words_seen}");
    assert!(with_html > 1000, "{with_html}");
    assert!(with_removed > 300, "{with_removed}");
    assert!(with_table > 300, "{with_table}");
}

/// Nesting far past the depth bound but under the node bound is refused
/// while the tree is being built. Without that refusal a tree this deep
/// would be finished first, and dropping it would recurse once per level.
#[test]
fn nesting_under_the_node_bound_is_still_refused_on_a_small_stack() {
    for levels in [33, 500, 5_000, 19_000] {
        let quotes = format!("{}a", "> ".repeat(levels));
        let emphasis = format!("{}a{}", "*a ".repeat(levels / 2), " a*".repeat(levels / 2));
        let refused = thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                let quotes = sanitize_markdown(&quotes).is_none();
                // Emphasis needs two characters a level, so its shallowest
                // case stays within the bound; it only must not overflow.
                let _ = sanitize_markdown(&emphasis);
                quotes
            })
            .expect("spawn")
            .join()
            .expect("no stack overflow");
        assert!(refused, "{levels}");
    }
}

#[test]
fn an_image_description_keeps_no_removed_autolink() {
    let document =
        sanitize("![source <urn:private> and *<ftp://h/x>* [k](urn:l) <https://m.example>](icon)");
    assert_eq!(
        document.blocks(),
        [paragraph(vec![Inline::Image {
            alt: "source  and  k https://m.example".to_string(),
            target: Target::Relative("icon".to_string()),
        }])]
    );
}

/// What one paragraph holds never changes how another is read. Every
/// document here is two paragraphs of hostile fragments, and must be the
/// two of them, each sanitized alone.
#[test]
fn a_paragraph_is_read_the_same_wherever_it_stands() {
    const PIECES: &[&str] = &[
        "w",
        " ",
        "*",
        "**",
        "_",
        "`",
        "``",
        "[",
        "]",
        "](https://e/)",
        "](javascript:x)",
        "![",
        "<b>",
        "</b>",
        "<b c=\"",
        "\">",
        "<",
        ">",
        "</",
        "<!--",
        "-->",
        "--!>",
        "<script>",
        "</script>",
        "</script",
        "<style>",
        "</style >",
        "<textarea>",
        "</textarea",
        "<title>",
        "<urn:a>",
        "<https://e/>",
        "<?",
        "?>",
        "<!X",
        "&amp;",
        "\\",
        "|",
        "~~",
        "\u{e9}",
        "\n",
    ];
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |bound: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state >> 33).expect("31 bits") % bound
    };
    let mut compared = 0;
    for _ in 0..60_000 {
        let mut one = |name: char| {
            // A letter at both ends of each line keeps it a paragraph.
            let mut text = String::from("x");
            for index in 0..next(14) {
                match PIECES[next(PIECES.len())] {
                    "w" => {
                        text.push(name);
                        text.push_str(&index.to_string());
                    }
                    "\n" => text.push_str("x\nx"),
                    piece => text.push_str(piece),
                }
            }
            text + "x"
        };
        let (first, second) = (one('m'), one('n'));
        let together = sanitize_markdown(&format!("{first}\n\n{second}"));
        let apart = sanitize_markdown(&first).zip(sanitize_markdown(&second));
        let apart = apart.map(|(first, second)| [first.blocks(), second.blocks()].concat());
        compared += usize::from(apart.is_some());
        assert_eq!(
            together.map(|document| document.blocks().to_vec()),
            apart,
            "{first:?} then {second:?}"
        );
    }
    assert_eq!(compared, 60_000);
}

/// Work stays in proportion to the input for the constructs that end at a
/// closer found further on, whether or not one is there.
#[test]
fn repeated_openers_and_closers_take_linear_work() {
    for unit in [
        "<!---->",
        "<!--a--!>",
        "<!--",
        "</script ",
        "</script",
        "<script>",
        "<b '",
        "<?",
        "<![CDATA[",
        "<![CDATA[]]>",
    ] {
        for lead in ["<div>", "a <script> ", "![a <script>", "a "] {
            let mut input = String::from(lead);
            input.push_str(&unit.repeat((MAX_INPUT_BYTES - lead.len()) / unit.len()));
            let start = std::time::Instant::now();
            let _ = sanitize_markdown(&input);
            // Linear work takes milliseconds here even in a debug build.
            assert!(start.elapsed().as_secs() < 5, "{lead:?} then {unit:?}");
        }
    }
}

/// A code block that shows `source`, a raw HTML block, as it is written.
fn html(source: &str) -> Block {
    Block::CodeBlock {
        language: Some("html".to_string()),
        text: source.to_string(),
    }
}

fn code(source: &str) -> Inline {
    Inline::Code(source.to_string())
}

/// An HTML block is shown whole, as written: tags, attributes, comments,
/// lines and indentation, whatever an HTML reader would make of it.
#[test]
fn an_html_block_is_shown_as_written() {
    for source in [
        "<div onclick=\"steal()\">Hello <b>world</b></div>",
        "<script>alert('x')</script>",
        "<script>\nlet a = 1 <b;\n\n    return `\n\n`;\n</script>\n",
        "<style>body { color: red }</style>",
        "<iframe src=\"https://evil.example\">frame text</iframe>",
        "<form action=\"https://evil.example\"><input name=\"pw\" value=\"secret\">Submit</form>",
        "<object data=\"x.swf\">\nfallback</object>",
        "<svg onload=\"alert(1)\">\n<text onmouseover=\"steal()\">drawn</text></svg>",
        "<pre>if safe:\n    deploy()</pre>\n",
        "<!-- hidden -->visible",
        "<div><p>never closed",
        "<div\nclass=\"a\">split</div>\nmore",
        "<img src=\"x\" onerror=\"alert(1)\">",
        "<![CDATA[ kept ]]> too",
        "<?review author's note?>Don't<br>deploy.",
        "<!DOCTYPE it's>Don't<br>stop",
        "<div data-filter=owner='>Don't <b>deploy</b>.</div>",
        "<div>Check a<b before deploying</div>",
        "<div><script>const a = \"<!--<script></script>-->\"; const b = \"<!--keep-->\";</script></div>",
        "<div>&lt;b&gt; &amp; caf&eacute; [x](javascript:y)</div>",
    ] {
        assert_eq!(sanitize(source).blocks(), [html(source)], "{source}");
    }
    assert_eq!(
        sanitize("a\n\n<div>\n*b*\n\n*c*").blocks(),
        [
            plain("a"),
            html("<div>\n*b*\n"),
            paragraph(vec![Inline::Emphasis(vec![text("c")])]),
        ],
        "a block ends where Markdown ends it, and the rest is read as Markdown"
    );
}

/// An HTML block inside a list or a quote holds its own source, without
/// the markers of what contains it.
#[test]
fn an_html_block_in_a_container_has_no_container_markers() {
    assert_eq!(
        sanitize("> <div>\n>   inner\n> </div>\n").blocks(),
        [Block::BlockQuote(vec![html("<div>\n  inner\n</div>\n")])]
    );
    assert_eq!(
        sanitize("- <div>\n    block\n  </div>\n").blocks(),
        [Block::List {
            start: None,
            items: vec![vec![html("<div>\n  block\n</div>\n")]],
        }]
    );
}

/// An inline tag, comment or similar is shown as written, as code, and
/// the text around and between is read as Markdown.
#[test]
fn inline_html_is_shown_as_written() {
    for (markdown, inlines) in [
        (
            "x <span\nclass=\"a\">*y*</span> z",
            vec![
                text("x "),
                code("<span\nclass=\"a\">"),
                Inline::Emphasis(vec![text("y")]),
                code("</span>"),
                text(" z"),
            ],
        ),
        (
            "Node 18<br>Node 20",
            vec![text("Node 18"), code("<br>"), text("Node 20")],
        ),
        (
            "a <!-- it's --> b <?c d?> <![CDATA[e]]>",
            vec![
                text("a "),
                code("<!-- it's -->"),
                text(" b "),
                code("<?c d?>"),
                text(" "),
                code("<![CDATA[e]]>"),
            ],
        ),
        (
            "a <script>b <important> c</script>",
            vec![
                text("a "),
                code("<script>"),
                text("b "),
                code("<important>"),
                text(" c"),
                code("</script>"),
            ],
        ),
        (
            "![a <b>c</b>](https://x.example/i.png)",
            vec![Inline::Image {
                alt: "a <b>c</b>".to_string(),
                target: https("https://x.example/i.png"),
            }],
        ),
    ] {
        assert_eq!(
            sanitize(markdown).blocks(),
            [paragraph(inlines)],
            "{markdown}"
        );
    }
    let source = "<button onclick=\"a() // b\n  c()\n\td()\">";
    for (lead, item) in [("x ", "\n"), ("> x ", "\n> "), ("- x ", "\n  ")] {
        let document = sanitize(&format!("{lead}{}", source.replace('\n', item)));
        let shown = format!("{:?}", document.blocks());
        let expected = format!("{:?}", paragraph(vec![text("x "), code(source)]));
        assert!(shown.contains(&expected), "{lead}: {shown}");
    }
    let document = sanitize("| <b>h</b> |\n|---|\n| c | <ops@example.com> a < b |\n");
    assert_eq!(
        document.blocks(),
        [Block::Table {
            alignments: vec![Alignment::None],
            header: vec![vec![code("<b>"), text("h"), code("</b>")]],
            rows: vec![vec![vec![text("c")], vec![text("<ops@example.com> a < b")]]],
        }]
    );
}

#[test]
fn entities_decode_in_markdown() {
    let document = sanitize("&lt;script&gt;alert(1)&lt;/script&gt; &amp; caf&eacute;");
    assert_eq!(
        document.blocks(),
        [plain("<script>alert(1)</script> & café")]
    );
}

/// A removed autolink keeps no text, so its address spends neither the
/// node bound nor the depth bound.
#[test]
fn a_removed_autolinks_address_spends_no_bound() {
    let links = MAX_NODES - 1;
    let document = sanitize(&"<ab:x>".repeat(links));
    assert_eq!(node_count(&document), MAX_NODES);
    assert_eq!(sanitize_markdown(&"<ab:x>".repeat(links + 1)), None);

    // A quote per level, then the paragraph, then the link at the bound.
    let quotes = "> ".repeat(MAX_NESTING - 2);
    let document = sanitize(&format!("{quotes}<ab:x>"));
    assert_eq!(depth(&document), MAX_NESTING);
    assert_eq!(sanitize_markdown(&format!("> {quotes}<ab:x>")), None);
}

/// The table syntax pads each row to the header's width, so cells can far
/// outnumber the bytes that ask for them. That must not cost the time of
/// building them all.
#[test]
fn wide_tables_with_short_rows_take_bounded_work() {
    for columns in [50, 500, 5_000, 30_000] {
        let head = format!("{}\n{}\n", "|a".repeat(columns), "|-".repeat(columns));
        let rows = (MAX_INPUT_BYTES - head.len()) / 2;
        let one = format!("{head}{}", "|\n".repeat(rows));
        let table = format!("{head}{}\n", "|\n".repeat(columns.min(rows)));
        let many = table.repeat(MAX_INPUT_BYTES / table.len());
        for input in [one, many] {
            let start = std::time::Instant::now();
            let _ = sanitize_markdown(&input);
            assert!(start.elapsed().as_secs() < 5, "{columns} columns");
        }
    }
}
