//! Secret-shaped values are replaced before text reaches a checkpoint or a
//! startup brief (TM-001-R6). The rules mirror the VP-S29 observer's
//! redaction (docs/evidence/VP-001/procedures/vp-s29-observations.mjs).

use omnifrons_domain::redaction::scrub_secrets;

#[test]
fn each_secret_shape_is_redacted() {
    let long_run = "Ab3".repeat(14);
    for (text, expected) in [
        (
            "Authorization: Basic dXNlcjpwYXNz\nnext",
            "Authorization: <redacted>\nnext",
        ),
        (
            "use bearer abc.DEF_123~x/y= now",
            "use bearer <redacted> now",
        ),
        ("key sk-ant-abcdefgh1234 end", "key <redacted> end"),
        ("token ghp_abcdefgh, more", "token <redacted>, more"),
        ("AIzaSyABCDEFGH", "<redacted>"),
        (&format!("id {long_run} done") as &str, "id <redacted> done"),
    ] {
        assert_eq!(scrub_secrets(text), expected, "{text}");
    }
}

#[test]
fn ordinary_text_digests_and_paths_are_kept() {
    let digest = "ab".repeat(32);
    for text in [
        "Draft release notes for version 1.2.0.\nChanges: added an export button.",
        "skills/release-notes/SKILL.md and docs/handoff-transaction-protocol.md",
        &digest as &str,
        "sk-short",
        "bearer",
    ] {
        assert_eq!(scrub_secrets(text), text, "{text}");
    }
}

#[test]
fn scrubbing_is_idempotent() {
    let text = "Authorization: x\nbearer tok\nsk-abcdefghij";
    let once = scrub_secrets(text);
    assert_eq!(scrub_secrets(&once), once);
}

#[test]
fn a_prefixed_token_after_punctuation_is_redacted() {
    for (text, expected) in [
        ("flag --sk-ant-abcdefgh1234 end", "flag --<redacted> end"),
        ("x_ghp_abcdefgh1", "x_<redacted>"),
        ("name-sk-short", "name-sk-short"),
        ("keys/sk-ant-abcdefgh1234.txt", "keys/<redacted>.txt"),
    ] {
        assert_eq!(scrub_secrets(text), expected, "{text}");
    }
}

/// A run of 40 or more is hidden whole, a key prefix inside it too, so
/// no head of the run before the prefix stays visible.
#[test]
fn a_long_run_with_a_key_prefix_inside_is_hidden_whole() {
    for (text, expected) in [
        (
            "token_ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "<redacted>",
        ),
        (
            "N8ST5_U5FkHax_ghp_wfHEVVUIApxsz5c1a9a5221709fcc39a",
            "<redacted>",
        ),
        (
            "id x-sk-ant-abcdefghijklmnopqrstuvwxyz0123456789 end",
            "id <redacted> end",
        ),
        ("x_ghp_abcdefgh1", "x_<redacted>"),
    ] {
        assert_eq!(scrub_secrets(text), expected, "{text}");
        assert_eq!(scrub_secrets(expected), expected, "{expected}");
    }
}

#[test]
fn bearer_inside_a_longer_word_is_kept() {
    for text in [
        "pallbearer duties",
        "_bearer abc",
        "Xbearer abc",
        "9bearer abc",
    ] {
        assert_eq!(scrub_secrets(text), text, "{text}");
    }
}

#[test]
fn bearer_after_a_non_word_character_is_redacted() {
    for (text, expected) in [
        ("\u{e9}bearer xyz", "\u{e9}bearer <redacted>"),
        ("bearer-bearer tok", "bearer-bearer <redacted>"),
        ("(bearer tok)", "(bearer <redacted>)"),
    ] {
        assert_eq!(scrub_secrets(text), expected, "{text:?}");
    }
}

/// Every character JavaScript's `\s` accepts, which the observer's
/// `bearer\s+` uses.
const OBSERVER_WHITESPACE: [char; 25] = [
    '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}',
    '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}',
    '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
];

#[test]
fn any_whitespace_the_observer_accepts_may_precede_the_bearer_token() {
    assert_eq!(scrub_secrets("Bearer\nTOKENabc"), "Bearer\n<redacted>");
    assert_eq!(
        scrub_secrets("bearer\u{a0}TOKENabc"),
        "bearer\u{a0}<redacted>"
    );
    for space in OBSERVER_WHITESPACE {
        let text = format!("bearer{space}{space}TOKENabc end");
        let expected = format!("bearer{space}{space}<redacted> end");
        assert_eq!(scrub_secrets(&text), expected, "{text:?}");
    }
    // U+0085 is Unicode whitespace but not in JavaScript's `\s`.
    assert_eq!(
        scrub_secrets("bearer\u{85}TOKENabc"),
        "bearer\u{85}TOKENabc"
    );
}

/// The union of the observer's `authorization:\s*` rule and the scrub's
/// line rule: whitespace after the label is kept, line breaks included, and
/// the value runs to the end of the line it starts on, past a lone `\r`.
#[test]
fn the_authorization_value_is_what_either_side_redacted() {
    for (text, expected) in [
        ("authorization:\nnext", "authorization:\n<redacted>"),
        ("authorization: a\rb", "authorization: <redacted>"),
        ("authorization:\u{a0}tok", "authorization:\u{a0}<redacted>"),
        (
            "authorization:\r\n\r\nnext\r\nkept",
            "authorization:\r\n\r\n<redacted>\r\nkept",
        ),
        ("Authorization:  \n", "Authorization:  \n<redacted>"),
        (
            "AUTHORIZATION:\u{feff}tok",
            "AUTHORIZATION:\u{feff}<redacted>",
        ),
        (
            "authorization:\u{2028}tok\u{2028}more",
            "authorization:\u{2028}<redacted>",
        ),
        ("authorization:\u{85}tok", "authorization:<redacted>"),
        (
            "x authorization: a\rauthorization: b\nc",
            "x authorization: <redacted>\nc",
        ),
        (
            "authorization:\nauthorization: b\nc",
            "authorization:\n<redacted>\nc",
        ),
        (
            "authorization: a\rauthorization:\r\nnext",
            "authorization: <redacted>\r\n<redacted>",
        ),
        (
            "authorization: a authorization:\nnext\nkept",
            "authorization: <redacted>\n<redacted>\nkept",
        ),
        (
            "authorization: a\rauthorization:",
            "authorization: <redacted>",
        ),
        (
            "authorization: \rx authorization: \r",
            "authorization: \r<redacted>\r",
        ),
    ] {
        assert_eq!(scrub_secrets(text), expected, "{text:?}");
        assert_eq!(scrub_secrets(expected), expected, "{expected:?}");
    }
}

/// The bearer rule reads the text before authorization values are
/// redacted, so a `bearer` inside a value still hides its token on the
/// next line, as either side did when the value stopped earlier.
#[test]
fn a_bearer_token_on_the_next_line_is_hidden_when_its_word_is_in_a_value() {
    for (text, expected) in [
        (
            "authorization: a\rbearer\nnext",
            "authorization: <redacted>\n<redacted>",
        ),
        (
            "authorization:\nbearer\ntok",
            "authorization:\n<redacted>\n<redacted>",
        ),
        (
            "authorization: x bearer\nnext",
            "authorization: <redacted>\n<redacted>",
        ),
        ("bearer authorization: x", "bearer <redacted>: <redacted>"),
        (
            "authorization: a bearer\nbearer\ntok",
            "authorization: <redacted>\n<redacted>\n<redacted>",
        ),
        ("bearer bearer tok", "bearer <redacted> <redacted>"),
    ] {
        assert_eq!(scrub_secrets(text), expected, "{text:?}");
        assert_eq!(scrub_secrets(expected), expected, "{expected:?}");
    }
}

#[test]
fn the_authorization_value_still_ends_at_its_line_end() {
    for (text, expected) in [
        (
            "Authorization: x\r\nnext",
            "Authorization: <redacted>\r\nnext",
        ),
        (
            "authorization: a\r\r\nb",
            "authorization: <redacted>\r\r\nb",
        ),
        ("authorization:", "authorization:<redacted>"),
        (
            "line one\nauthorization:\ttok\nline three",
            "line one\nauthorization:\t<redacted>\nline three",
        ),
    ] {
        assert_eq!(scrub_secrets(text), expected, "{text:?}");
    }
}
