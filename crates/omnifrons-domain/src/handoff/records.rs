//! The record framing the manifest and the envelope share: a sequence of
//! `key=<byte length>:<value>\n`, as the switch checkpoint uses
//! (`crate::switch_checkpoint` § Encoding), so a value may hold any text.
//! The first record is `schema=<name>/<major>.<minor>`.

/// The most bytes one record's value may carry.
pub(super) const RECORD_MAX_BYTES: usize = 64 * 1024;

/// Why a text is not a well-framed sequence of records.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FramingError {
    /// The text ends inside a record.
    #[error("the text ends inside a record")]
    Truncated,
    /// A key is empty or holds a character outside `[a-z0-9._-]`.
    #[error("a record key is empty or not lowercase ASCII")]
    BadKey,
    /// A length is not a canonical decimal, or exceeds the record bound.
    #[error("a record length is not canonical or exceeds the bound")]
    BadLength,
    /// A value is not followed by a line break.
    #[error("a record value is not followed by a line break")]
    MissingNewline,
    /// The text holds more records than its reader takes, refused before
    /// the excess is materialized.
    #[error("the text holds more records than the bound")]
    TooManyRecords,
}

/// One decoded record.
pub(super) struct Record<'a> {
    pub(super) key: &'a str,
    pub(super) value: &'a str,
}

/// Append the record `key=<len>:<value>\n` to `out`.
pub(super) fn push(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push('=');
    out.push_str(&value.len().to_string());
    out.push(':');
    out.push_str(value);
    out.push('\n');
}

/// The fewest bytes one record takes: `k=0:\n`.
pub(super) const RECORD_MIN_BYTES: usize = 5;

/// Every record of `text`, in order, at most `max_records` of them: a
/// text holding more is refused when the next record would pass the
/// bound, so a remote's text cannot make this allocate past it.
pub(super) fn parse(text: &str, max_records: usize) -> Result<Vec<Record<'_>>, FramingError> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if out.len() == max_records {
            return Err(FramingError::TooManyRecords);
        }
        let equals = rest.find('=').ok_or(FramingError::Truncated)?;
        let key = &rest[..equals];
        let key_ok = !key.is_empty()
            && key.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'.' | b'_' | b'-')
            });
        if !key_ok {
            return Err(FramingError::BadKey);
        }
        let after_key = &rest[equals + 1..];
        let colon = after_key.find(':').ok_or(FramingError::Truncated)?;
        let len = canonical_decimal(&after_key[..colon])
            .filter(|len| *len <= RECORD_MAX_BYTES)
            .ok_or(FramingError::BadLength)?;
        let value_start = colon + 1;
        let value_end = value_start + len;
        if value_end >= after_key.len() {
            return Err(FramingError::Truncated);
        }
        if !after_key.is_char_boundary(value_end) {
            return Err(FramingError::BadLength);
        }
        if after_key.as_bytes()[value_end] != b'\n' {
            return Err(FramingError::MissingNewline);
        }
        out.push(Record {
            key,
            value: &after_key[value_start..value_end],
        });
        rest = &after_key[value_end + 1..];
    }
    Ok(out)
}

/// `text` as a canonical decimal: digits only, no leading zero but `0`.
pub(super) fn canonical_u64(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

/// [`canonical_u64`], as a `usize`.
fn canonical_decimal(text: &str) -> Option<usize> {
    canonical_u64(text).and_then(|value| usize::try_from(value).ok())
}

/// The `(major, minor)` of a `schema` value `<name>/<major>.<minor>`,
/// each a canonical decimal; `None` for any other shape or name.
pub(super) fn parse_schema(value: &str, name: &str) -> Option<(u32, u32)> {
    let version = value.strip_prefix(name)?.strip_prefix('/')?;
    let (major, minor) = version.split_once('.')?;
    let number = |text: &str| -> Option<u32> {
        canonical_u64(text).and_then(|value| u32::try_from(value).ok())
    };
    Some((number(major)?, number(minor)?))
}
