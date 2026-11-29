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
