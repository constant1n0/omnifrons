//! The handoff commit's message: how the unsigned envelope and the
//! manifest travel with the managed ref (S1).
//!
//! ```text
//! Omnifrons handoff <handoff id>
//!
//! envelope=<byte length>:<envelope text without workspace.commit>
//! manifest=<byte length>:<manifest canonical bytes>
//! ```
//!
//! A commit cannot name its own id, so the envelope's `workspace.commit`
//! record is left out; the receiver appends it with the commit it fetched
//! before parsing (a message that already holds one parses as a duplicate
//! and is refused). The manifest travels because its origins (a tracked
//! addition or a selected untracked file) cannot be recomputed from the
//! trees; the receiver recomputes everything else and compares digests.
//! Neither part holds a secret or an absolute path (HTP-001-R18): the
//! envelope holds ids and digests, the manifest repository-relative paths
//! the tree already carries. From envelope 1.1 the envelope also holds the
//! state vector's records (the task, the runtime plane and the memory
//! plane), inside the `envelope` record: the message still has exactly
//! two records. The task is the one free-text field; the sender checks it
//! at approval and the domain checks it again whenever an envelope is
//! parsed, so a received task never holds a secret-shaped value or an
//! absolute path.

use omnifrons_domain::handoff::envelope::{Envelope, EnvelopeFields};
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId};
use omnifrons_domain::handoff::manifest::Manifest;

use super::record::{parse_framed, push};

/// The largest message a receiver reads: a manifest at its entry cap.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Why a commit message is not a handoff message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MessageError {
    /// The subject, framing or size is wrong.
    #[error("the commit message is not a handoff message")]
    Malformed,
    /// The envelope does not parse.
    #[error("the handoff envelope is invalid: {0}")]
    Envelope(omnifrons_domain::handoff::envelope::EnvelopeError),
    /// The manifest does not decode.
    #[error("the handoff manifest is invalid: {0}")]
    Manifest(omnifrons_domain::handoff::manifest::ManifestError),
}

/// The subject line of `handoff`'s commit.
#[must_use]
pub fn subject(handoff: &HandoffId) -> String {
    format!("Omnifrons handoff {handoff}")
}

/// The message of the commit `fields` describes; `fields.commit` is
/// ignored (any id of the base's format will do).
///
/// # Errors
/// What [`Envelope::new`] refuses.
pub fn encode(fields: EnvelopeFields, manifest: &Manifest) -> Result<String, MessageError> {
    let placeholder = fields.base.clone();
    let envelope = Envelope::new(EnvelopeFields {
        commit: placeholder.clone(),
        ..fields
    })
    .map_err(MessageError::Envelope)?;
    let commit_record = format!(
        "workspace.commit={}:{placeholder}\n",
        placeholder.as_str().len()
    );
    let text = envelope.encode().replacen(&commit_record, "", 1);
    let mut out = format!("{}\n\n", subject(&envelope.fields().handoff));
    push(&mut out, "envelope", &text);
    push(
        &mut out,
        "manifest",
        &String::from_utf8_lossy(&manifest.canonical_bytes()),
    );
    Ok(out)
}

/// The envelope and the manifest a handoff commit's message carries,
/// and the manifest's bytes as they came, for the digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    /// The envelope, its `workspace.commit` the fetched commit.
    pub envelope: Envelope,
    /// The sender's manifest.
    pub manifest: Manifest,
    /// The manifest's bytes exactly as the message holds them.
    pub manifest_bytes: Vec<u8>,
}

/// Read the message of the fetched `commit`.
///
/// # Errors
/// [`MessageError`] naming what is wrong.
pub fn decode(message: &str, commit: &GitObjectId) -> Result<Decoded, MessageError> {
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(MessageError::Malformed);
    }
    let (subject_line, body) = message.split_once("\n\n").ok_or(MessageError::Malformed)?;
    // Exactly two records travel; a third is refused before the rest of a
    // (possibly 64 MiB) body is materialized.
    let fields = parse_framed(body, 2).map_err(|_| MessageError::Malformed)?;
    let [("envelope", envelope), ("manifest", manifest)] = fields[..] else {
        return Err(MessageError::Malformed);
    };
    let text = format!(
        "{envelope}workspace.commit={}:{commit}\n",
        commit.as_str().len()
    );
    let envelope = Envelope::parse(&text).map_err(MessageError::Envelope)?;
    if subject_line != subject(&envelope.fields().handoff) {
        return Err(MessageError::Malformed);
    }
    let manifest_bytes = manifest.as_bytes().to_vec();
    let manifest = Manifest::decode(&manifest_bytes).map_err(MessageError::Manifest)?;
    Ok(Decoded {
        envelope,
        manifest,
        manifest_bytes,
    })
}
