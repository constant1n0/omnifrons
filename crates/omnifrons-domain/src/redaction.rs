//! Replace secret-shaped values in text before it reaches a portable
//! artifact: a switch checkpoint or a startup brief (TM-001-R6,
//! HTP-001-R18).
//!
//! The rules mirror the VP-S29 observer's redaction
//! (`docs/evidence/VP-001/procedures/vp-s29-observations.mjs`), so the two
//! agree on what a secret looks like:
//! - the rest of a line after `authorization:` (any case);
//! - the token after the word `bearer` (not inside a longer word) and
//!   whitespace (any case);
//! - a token that starts with a known key prefix, at a run start or right
//!   after `-` or `_`, and has at least eight
//!   more characters;
//! - any run of 40 or more token characters that is not exactly a
//!   lowercase SHA-256 digest.
//!
//! This is a heuristic: it cannot prove a text holds no secret (RSP-001
//! D6), and the threat model discloses that gap.

/// What replaces each redacted value.
pub const REDACTED: &str = "<redacted>";

/// Known key prefixes, longest first where one extends another.
const PREFIXES: [&str; 6] = ["sk-ant-", "sk-", "ghp_", "gho_", "xoxb-", "AIza"];
/// How many characters must follow a prefix for the token to count.
const PREFIX_MIN_TAIL: usize = 8;
/// The shortest run of token characters redacted on length alone.
const LONG_RUN_MIN: usize = 40;

/// `text` with every secret-shaped value replaced by [`REDACTED`].
/// Idempotent: scrubbing a scrubbed text changes nothing.
#[must_use]
pub fn scrub_secrets(text: &str) -> String {
    let text = redact_authorization(text);
    let text = redact_bearer(&text);
    let text = redact_runs(&text, is_prefix_class, prefixed_token_start);
    redact_runs(&text, is_long_class, |run| {
        (run.len() >= LONG_RUN_MIN && !is_sha256_hex(run)).then_some(0)
    })
}

const fn is_prefix_class(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

const fn is_long_class(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'=' | b'_' | b'-')
}

const fn is_bearer_class(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
}

/// Where in `run` a prefixed token starts: at the run's start or right
/// after a `-` or `_`, so `--sk-...` and `x_ghp_...` are caught too.
fn prefixed_token_start(run: &str) -> Option<usize> {
    let bytes = run.as_bytes();
    (0..bytes.len())
        .filter(|&at| at == 0 || matches!(bytes[at - 1], b'-' | b'_'))
        .find(|&at| {
            PREFIXES.iter().any(|prefix| {
                run[at..]
                    .strip_prefix(prefix)
                    .is_some_and(|tail| tail.len() >= PREFIX_MIN_TAIL)
            })
        })
}

fn is_sha256_hex(run: &str) -> bool {
    run.len() == 64
        && run
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn redact_authorization(text: &str) -> String {
    const LABEL: &str = "authorization:";
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let ending = &line[body.len()..];
        match body.to_ascii_lowercase().find(LABEL) {
            Some(at) => {
                let after = at + LABEL.len();
                let value = &body[after..];
                let spaces = value.len() - value.trim_start_matches([' ', '\t']).len();
                out.push_str(&body[..after + spaces]);
                out.push_str(REDACTED);
            }
            None => out.push_str(body),
        }
        out.push_str(ending);
    }
    out
}

/// A word character of JavaScript's `\b` without the `u` flag: ASCII only,
/// so a non-ASCII letter before `bearer` is a word boundary.
const fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// A character of JavaScript's `\s`, which is not Rust's
/// [`char::is_whitespace`]: it adds U+FEFF and leaves out U+0085.
const fn is_observer_space(c: char) -> bool {
    // `\t` to `\r`, and the spaces U+2000 to U+200A.
    let ranges = matches!(c, '\t'..='\r' | '\u{2000}'..='\u{200a}');
    let singles = matches!(
        c,
        ' ' | '\u{a0}'
            | '\u{1680}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
    );
    ranges || singles || c == '\u{feff}'
}

/// The observer's `\bbearer\s+` followed by a token, any case: the word
/// `bearer` not inside a longer word, then whitespace, then the token.
fn redact_bearer(text: &str) -> String {
    const WORD: &str = "bearer";
    // ASCII lowercasing keeps every byte offset of `text`.
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut search) = (0, 0);
    while let Some(found) = lower[search..].find(WORD) {
        let start = search + found;
        let word_end = start + WORD.len();
        // A miss resumes right after the word, as the observer's scan
        // does, so `bearer-bearer x` still finds its second `bearer`.
        search = word_end;
        if start > 0 && is_word_byte(bytes[start - 1]) {
            continue;
        }
        let after = &text[word_end..];
        let token_start =
            word_end + (after.len() - after.trim_start_matches(is_observer_space).len());
        let token_len = bytes[token_start..]
            .iter()
            .take_while(|&&byte| is_bearer_class(byte))
            .count();
        if token_start > word_end && token_len > 0 {
            out.push_str(&text[copied..token_start]);
            out.push_str(REDACTED);
            copied = token_start + token_len;
            search = copied;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Replace every maximal run of `class` bytes from the offset
/// `secret_from` returns to the run's end; a run it returns `None` for is
/// kept. The class is ASCII-only, so every cut is a character boundary.
fn redact_runs(
    text: &str,
    class: fn(u8) -> bool,
    secret_from: impl Fn(&str) -> Option<usize>,
) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut index, mut copied) = (0, 0);
    while index < bytes.len() {
        if !class(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && class(bytes[index]) {
            index += 1;
        }
        if let Some(keep) = secret_from(&text[start..index]) {
            out.push_str(&text[copied..start + keep]);
            out.push_str(REDACTED);
            copied = index;
        }
    }
    out.push_str(&text[copied..]);
    out
}
