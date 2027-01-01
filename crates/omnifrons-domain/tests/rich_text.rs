//! The sanitized rich-text tree (ADR-0002 remediation RM-1, S7): its
//! scheme classification, the control and format characters it never
//! holds, and the limits that bound every walk over it.

use std::collections::BTreeMap;
use std::fs;
use std::thread;

use omnifrons_domain::rich_text::{
    Alignment, Block, HeadingLevel, Inline, MAX_NESTING, MAX_NODES, RichDocument, RichTextError,
    Target, is_stripped_control, strip_control_characters,
    strip_control_characters_keeping_newlines,
};

fn text(s: &str) -> Inline {
    Inline::Text(s.to_string())
}

fn paragraph(s: &str) -> Block {
    Block::Paragraph(vec![text(s)])
}

/// `inner` wrapped in `levels` block quotes.
fn quoted(levels: usize, inner: Block) -> Block {
    let mut block = inner;
    for _ in 0..levels {
        block = Block::BlockQuote(vec![block]);
    }
    block
}

/// A paragraph whose text sits under `levels` nested emphases.
fn emphasized(levels: usize) -> Block {
    let mut inline = text("x");
    for _ in 0..levels {
        inline = Inline::Emphasis(vec![inline]);
    }
    Block::Paragraph(vec![inline])
}

/// A paragraph whose text sits under `levels` nested links.
fn linked(levels: usize) -> Block {
    let mut inline = text("x");
    for _ in 0..levels {
        inline = Inline::Link {
            children: vec![inline],
            target: Target::Relative("a".to_string()),
        };
    }
    Block::Paragraph(vec![inline])
}

/// A paragraph under `levels` nested single-item lists: each list adds
/// two levels (the list and its item).
fn listed(levels: usize) -> Block {
    let mut block = paragraph("x");
    for _ in 0..levels {
        block = Block::List {
            start: None,
            items: vec![vec![block]],
        };
    }
    block
}

fn one_cell_table() -> Block {
    Block::Table {
        alignments: vec![Alignment::None],
        header: vec![vec![text("h")]],
        rows: vec![vec![vec![text("c")]]],
    }
}

fn document(block: Block) -> Result<RichDocument, RichTextError> {
    RichDocument::new(vec![block])
}

/// The code points `renderer/src/controlCharacters.ts` strips, read from
/// that file's own constants and combined exactly as its
/// `isStrippableControlCodePoint` combines them.
fn renderer_stripped_set() -> Vec<u32> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../renderer/src/controlCharacters.ts"
    );
    let source = fs::read_to_string(path).expect("controlCharacters.ts must be readable");
    let mut constants = BTreeMap::new();
    for line in source.lines() {
        let Some(rest) = line.trim().strip_prefix("const ") else {
            continue;
        };
        let Some((name, value)) = rest.split_once(" = 0x") else {
            continue;
        };
        let value = u32::from_str_radix(value.trim(), 16).expect("hex constant");
        constants.insert(name.trim().to_string(), value);
    }
    let get = |name: &str| {
        *constants
            .get(name)
            .unwrap_or_else(|| panic!("{name} missing"))
    };
    let mut ranges = vec![
        (0, get("TAB") - 1),
        (get("TAB") + 1, get("C0_MAX")),
        (get("DEL"), get("DEL")),
        (get("C1_MIN"), get("C1_MAX")),
    ];
    let format_ranges: Vec<&str> = constants
        .keys()
        .filter_map(|name| name.strip_suffix("_MIN"))
        .filter(|prefix| *prefix != "C1")
        .collect();
    assert_eq!(
        format_ranges.len(),
        5,
        "controlCharacters.ts gained or lost a range: {format_ranges:?}"
    );
    for prefix in format_ranges {
        ranges.push((get(&format!("{prefix}_MIN")), get(&format!("{prefix}_MAX"))));
    }
    (0..=0x0010_FFFF)
        .filter(|cp| ranges.iter().any(|&(low, high)| (low..=high).contains(cp)))
        .collect()
}

#[test]
fn stripped_set_equals_the_renderer_ranges() {
    let ours: Vec<u32> = (0..=0x0010_FFFF)
        .filter_map(char::from_u32)
        .filter(|&c| is_stripped_control(c))
        .map(u32::from)
        .collect();
    assert_eq!(ours, renderer_stripped_set());
}

#[test]
fn stripping_keeps_tab_and_only_the_multiline_form_keeps_newlines() {
    let raw = "a\tb\nc\r\u{0}\u{7f}\u{85}\u{200b}\u{200e}\u{202e}\u{2066}\u{2028}d";
    assert_eq!(strip_control_characters(raw), "a\tbcd");
    assert_eq!(strip_control_characters_keeping_newlines(raw), "a\tb\ncd");
}

#[test]
fn allowed_schemes_keep_their_cleaned_address() {
    for (address, expected) in [
        (
            "https://example.com/a?b=c#d",
            Target::Https("https://example.com/a?b=c#d".into()),
        ),
        (
            "HTTPS://Example.com",
            Target::Https("HTTPS://Example.com".into()),
        ),
        (
            "http://example.com",
            Target::Http("http://example.com".into()),
        ),
        (
            "hTtP://example.com",
            Target::Http("hTtP://example.com".into()),
        ),
        (
            "mailto:someone@example.com",
            Target::Mailto("mailto:someone@example.com".into()),
        ),
        ("MAILTO:a@b.c", Target::Mailto("MAILTO:a@b.c".into())),
        (
            "  https://example.com  ",
            Target::Https("https://example.com".into()),
        ),
        ("ht\ttps://x.y", Target::Https("https://x.y".into())),
        (
            "https://x\u{200b}.y\u{202e}/\u{0}p",
            Target::Https("https://x.y/p".into()),
        ),
    ] {
        assert_eq!(Target::from_address(address), expected, "{address:?}");
    }
}

#[test]
fn relative_references_are_relative() {
    for address in [
        "docs/readme.md",
        "./a:b",
        "../up",
        "/absolute/path",
        "#fragment",
        "page#x:y",
        "?q=a:b",
        "dir/file:with-colon",
        "",
        "%6Aavascript-like-but-no-colon",
        "javascript\u{ff1a}alert(1)",
    ] {
        assert_eq!(
            Target::from_address(address),
            Target::Relative(address.to_string()),
            "{address:?}"
        );
    }
}

#[test]
fn every_other_scheme_and_network_paths_are_removed() {
    for address in [
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "  javascript:alert(1)",
        "\u{1}javascript:alert(1)",
        "java\tscript:alert(1)",
        "java\nscript:alert(1)",
        "java\rscript:alert(1)",
        "java\u{0}script:alert(1)",
        "java\u{200b}script:alert(1)",
        "java\u{202e}script:alert(1)",
        "data:text/html,<script>alert(1)</script>",
        "blob:https://example.com/uuid",
        "vbscript:msgbox(1)",
        "file:///etc/passwd",
        "FILE:///C:/x",
        "C:\\Users\\someone\\secret.txt",
        "c:/windows",
        "ftp://example.com",
        "tel:+123",
        "%6Aavascript:alert(1)",
        "java script:alert(1)",
        "//evil.example/x",
        "\\\\evil.example\\share",
        "/\\evil.example",
        "\\/evil.example",
        "  //evil.example",
        "a:b",
    ] {
        assert_eq!(
            Target::from_address(address),
            Target::Removed,
            "{address:?}"
        );
    }
}

#[test]
fn heading_levels_are_one_to_six() {
    assert_eq!(HeadingLevel::new(0), None);
    assert_eq!(HeadingLevel::new(7), None);
    for level in 1..=6 {
        assert_eq!(HeadingLevel::new(level).map(HeadingLevel::get), Some(level));
    }
}

#[test]
fn nesting_is_refused_one_level_past_the_limit() {
    assert_eq!(MAX_NESTING, 32);
    // Quotes: each quote, the paragraph and its text are one level each.
    assert!(document(quoted(30, paragraph("x"))).is_ok());
    assert_eq!(
        document(quoted(31, paragraph("x"))),
        Err(RichTextError::TooDeep)
    );
    // Emphasis: the paragraph, each emphasis and the text.
    assert!(document(emphasized(30)).is_ok());
    assert_eq!(document(emphasized(31)), Err(RichTextError::TooDeep));
    // Links, the same way.
    assert!(document(linked(30)).is_ok());
    assert_eq!(document(linked(31)), Err(RichTextError::TooDeep));
    // Lists: each list and each item.
    assert!(document(listed(15)).is_ok());
    assert_eq!(document(quoted(1, listed(15))), Err(RichTextError::TooDeep));
    // Tables: the table, its row and its cell.
    assert!(document(quoted(28, one_cell_table())).is_ok());
    assert_eq!(
        document(quoted(29, one_cell_table())),
        Err(RichTextError::TooDeep)
    );
}

#[test]
fn node_count_is_refused_one_past_the_limit() {
    assert_eq!(MAX_NODES, 20_000);
    assert!(RichDocument::new(vec![Block::Rule; MAX_NODES]).is_ok());
    assert_eq!(
        RichDocument::new(vec![Block::Rule; MAX_NODES + 1]),
        Err(RichTextError::TooManyNodes)
    );
    // A list, its item, the paragraph and the text are four nodes; a
    // table, its two rows, two cells and two texts are seven.
    let mut blocks = vec![listed(1), one_cell_table()];
    blocks.extend(vec![Block::Rule; MAX_NODES - 11]);
    assert!(RichDocument::new(blocks.clone()).is_ok());
    blocks.push(Block::Rule);
    assert_eq!(RichDocument::new(blocks), Err(RichTextError::TooManyNodes));
}

#[test]
fn a_control_character_is_refused_in_every_string() {
    let link = |target: Target| {
        Block::Paragraph(vec![Inline::Link {
            children: vec![text("x")],
            target,
        }])
    };
    for block in [
        paragraph("a\nb"),
        paragraph("a\u{202e}b"),
        Block::Paragraph(vec![Inline::Code("a\u{0}b".into())]),
        Block::Paragraph(vec![Inline::Image {
            alt: "a\u{200b}b".into(),
            target: Target::Removed,
        }]),
        Block::CodeBlock {
            language: None,
            text: "a\u{7f}\n".into(),
        },
        Block::CodeBlock {
            language: Some("r\u{2066}s".into()),
            text: String::new(),
        },
        Block::FrontMatter("a\u{85}\n".into()),
        link(Target::Relative("a\u{1}b".into())),
    ] {
        assert_eq!(
            document(block.clone()),
            Err(RichTextError::ControlCharacter),
            "{block:?}"
        );
    }
    for block in [
        paragraph("a\tb"),
        Block::CodeBlock {
            language: Some("rust".into()),
            text: "a\n\tb\n".into(),
        },
        Block::Paragraph(vec![Inline::Code("a\n\tb".into())]),
        Block::FrontMatter("a: 1\nb: 2\n".into()),
    ] {
        assert!(document(block.clone()).is_ok(), "{block:?}");
    }
}

#[test]
fn a_language_is_trimmed_and_never_empty() {
    for language in ["", " ", " rust", "rust\t"] {
        let block = Block::CodeBlock {
            language: Some(language.into()),
            text: String::new(),
        };
        assert_eq!(
            document(block),
            Err(RichTextError::Language),
            "{language:?}"
        );
    }
    let block = Block::CodeBlock {
        language: Some("rust ignore".into()),
        text: String::new(),
    };
    assert!(document(block).is_ok());
}

#[test]
fn a_target_must_match_its_own_address() {
    let link = |target: Target| {
        Block::Paragraph(vec![Inline::Link {
            children: vec![text("x")],
            target,
        }])
    };
    let image = |target: Target| {
        Block::Paragraph(vec![Inline::Image {
            alt: "x".into(),
            target,
        }])
    };
    for target in [
        Target::Https("javascript:alert(1)".into()),
        Target::Http("https://x".into()),
        Target::Mailto("https://x".into()),
        Target::Relative("//evil.example".into()),
        Target::Relative(" a".into()),
    ] {
        assert_eq!(document(link(target.clone())), Err(RichTextError::Target));
        assert_eq!(document(image(target)), Err(RichTextError::Target));
    }
    for target in [
        Target::Https("https://x".into()),
        Target::Http("http://x".into()),
        Target::Mailto("mailto:a@b".into()),
        Target::Relative("a/b".into()),
        Target::Removed,
    ] {
        assert!(document(link(target.clone())).is_ok());
        assert!(document(image(target)).is_ok());
    }
}

#[test]
fn the_deepest_document_is_walked_on_a_small_stack() {
    let worker = thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let blocks = vec![
                quoted(30, paragraph("x")),
                emphasized(30),
                linked(30),
                listed(15),
                quoted(28, one_cell_table()),
            ];
            let doc = RichDocument::new(blocks).expect("at the limit");
            let copy = doc.clone();
            assert_eq!(copy, doc);
            let pretty = format!("{copy:#?}");
            let plain = format!("{copy:?}");
            assert!(pretty.len() > plain.len());
            drop(copy);
            drop(doc);
            let too_deep = RichDocument::new(vec![quoted(64, paragraph("x"))]);
            assert_eq!(too_deep, Err(RichTextError::TooDeep));
        })
        .expect("spawn");
    worker.join().expect("no stack overflow");
}

#[test]
fn the_document_keeps_its_blocks_and_count() {
    let doc = RichDocument::new(vec![paragraph("a"), Block::Rule]).expect("valid");
    assert_eq!(doc.blocks(), &[paragraph("a"), Block::Rule]);
}

/// An `http` or `https` address is kept only when it names its host the
/// one way every reader agrees on: `//`, then a host that no user-info or
/// backslash can disguise.
#[test]
fn a_web_address_that_hides_its_host_is_removed() {
    for address in [
        "https:good.example",
        "https:/good.example",
        "https:",
        "https://",
        "https:///good.example",
        "https:\\\\good.example",
        "https:/\\good.example",
        "https://\\good.example",
        "https://?q",
        "https://#f",
        "https://good.example@evil.example/",
        "https://good.example:443@evil.example",
        "https://good.example\\@evil.example/",
        "https://good.example\\.evil.example/",
        "HTTP:evil.example",
        "http://user@evil.example",
        "https://good.example evil.example/",
        "https://good.example\u{a0}.evil.example/",
        "https:/user@evil.example?next=https://good.example/",
        "https:evil.example/https://good.example/",
        "http:/evil.example#http://good.example",
    ] {
        assert_eq!(Target::from_address(address), Target::Removed, "{address}");
    }
    for address in [
        "https://good.example",
        "https://good.example:8443/a@b?c=d@e#f@g",
        "https://good.example/a\\b",
        "https://good.example?to=a@b",
        "https://[2001:db8::1]:8443/",
        "HTTPS://Good.Example/",
    ] {
        assert_eq!(
            Target::from_address(address),
            Target::Https(address.to_string()),
            "{address}"
        );
    }
}

/// A kept web address shows the host a browser would go to, character for
/// character (letter case aside). Anything a browser would first rewrite,
/// decode, renumber or refuse is removed instead.
#[test]
fn a_web_address_whose_host_a_browser_would_rewrite_is_removed() {
    for authority in [
        "\u{ff42}\u{ff4f}\u{ff4f}\u{ff4b}.example",
        "b\u{fc}cher.example",
        "book\u{3002}example",
        "%65xample.test",
        "example%2Etest",
        "example.test%20",
        "a%2fb.example",
        "127.1",
        "2130706433",
        "0x7f000001",
        "0177.0.0.1",
        "127.0.0.01",
        "127.0.0.1.",
        "1.2.3.0x4",
        "256.1.1.1",
        "good.example.1",
        "example.test:65536",
        "example.test:bad",
        "example.test:",
        "example.test:0443",
        "example.test:443:1",
        ":443",
        ".",
        "[broken]",
        "[::1",
        "[::1]x",
        "[0:0:0:0:0:0:0:1]",
        "[2001:DB8::0:1]",
        "[::ffff:1.2.3.4]",
        "[0:0::1]",
        "[1:0:2:3:4:5:6:7::]",
        "[0:0:0:0:1::2]",
        "0x",
        "0xff",
        "a.0X1f",
        "bad[host].example",
        "a<b.example",
        "a|b.example",
    ] {
        for scheme in ["http", "https"] {
            let address = format!("{scheme}://{authority}/path");
            assert_eq!(Target::from_address(&address), Target::Removed, "{address}");
        }
    }
    for authority in [
        "example.test",
        "Example.Test.",
        "a_b-c.example:8080",
        "example.test:0",
        "example.test:65535",
        "xn--bcher-kva.example",
        "localhost:3000",
        "127.0.0.1:8000",
        "[::1]",
        "[2001:db8::1]:8443",
        "[::]",
        "[::ffff:102:304]",
        "[1:0:2:3:4:5:6:7]",
        "[1::2:0:0:3]",
        "[1:0:0:2::]",
        "0xgateway",
        "a.0x1g",
        "xn--a.example",
        "1password.example",
        "3.example",
    ] {
        let address = format!("http://{authority}/\u{fc}?q=\u{fc}#%65");
        assert_eq!(
            Target::from_address(&address),
            Target::Http(address.clone()),
            "{address}"
        );
    }
}

/// Refusing a tree far past the depth bound never recurses into it, not
/// even to drop it.
#[test]
fn a_far_too_deep_tree_is_refused_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let (mut block, mut inline) = (Block::Rule, text("x"));
            for level in 0..200_000 {
                block = if level % 2 == 0 {
                    Block::BlockQuote(vec![block])
                } else {
                    Block::List {
                        start: None,
                        items: vec![vec![block]],
                    }
                };
                inline = Inline::Strong(vec![inline]);
            }
            let cell = Block::Table {
                alignments: vec![],
                header: vec![vec![inline]],
                rows: vec![],
            };
            for block in [block, cell] {
                assert_eq!(RichDocument::new(vec![block]), Err(RichTextError::TooDeep));
            }
        })
        .expect("spawn")
        .join()
        .expect("no stack overflow");
}
