//! The hydration use case (HAP-001-R27; target-architecture.md invariant
//! 12; ADR-0003): an explicit call that brings the bytes of a `synced`
//! heavy asset to this device and makes them visible only after they are
//! verified.
//!
//! The destination is staged first, so a device that cannot hold the copy
//! never costs a provider round trip. The bytes then stream from a source
//! provider's `open_published_within`, bounded by the record's size, into the
//! staged copy. The same pass digests them and counts them through the [`ContentHasher`] port. The copy is committed --
//! and so becomes visible at the destination -- only when both the digest
//! and the size equal the Catalog record's; on any other outcome it is
//! aborted, so nothing becomes visible and the asset stays `remote-only`.
//! A body longer than the record's size is cut off once it exceeds it, so
//! a hostile or broken provider cannot fill the disk; a provider that
//! materializes the object before it returns a reader bounds that transfer
//! with the same size (the port's `open_published_within`), and its refusal
//! is an integrity mismatch.
//!
//! Availability is not a record field (no Catalog schema change): the
//! result is this device's observation, computed by
//! [`omnifrons_domain::publication::derive_availability`].
//!
//! Limitations, disclosed:
//! - The observation is not persisted. How a device remembers `local`
//!   across restarts comes with the shell command and the real provider.
//! - Hydrating an asset this device already holds is not detected: the
//!   bytes are fetched and verified again, and a successful run replaces
//!   the previous copy atomically (the destination's commit is a rename).
//!   A failed re-hydration aborts its own staged copy and leaves the
//!   previous copy untouched, but its result describes this attempt only.
//! - Nothing calls this automatically; hydration is an explicit user
//!   action (invariant 12).

use std::io::{Read, Write};

use omnifrons_domain::publication::{
    Availability, CatalogRecord, ProviderState, derive_availability,
};

use crate::blob_store::{BlobStoreError, BlobStorePort, StagedObject};
use crate::content_hasher::ContentHasher;

/// Why a hydration did not make the asset `local`. Closed, and never
/// carries a device path or provider text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HydrationError {
    /// The record's provider state is not `synced` (HAP-001-R27): there is
    /// nothing confirmed to fetch.
    #[error("the provider has not confirmed the asset")]
    NotSynced,
    /// The record has no locator, or the source does not recognize it.
    #[error("the record has no usable provider locator")]
    BrokenLocator,
    /// The source has no object at the record's locator. Retrying cannot
    /// help until the provider holds the object again (a re-publication or
    /// a repair); the asset stays `remote-only`.
    #[error("the provider no longer holds the asset")]
    ObjectMissing,
    /// The source could not open the object, or failed while it was read.
    /// Transient as far as this use case can tell: worth retrying later.
    /// The asset stays `remote-only`.
    #[error("the provider could not deliver the asset")]
    ProviderFailed,
    /// The delivered bytes do not match the record's digest or size.
    #[error("the downloaded bytes do not match the recorded digest and size")]
    IntegrityMismatch,
    /// This device could not stage, write, or commit the copy.
    #[error("the asset could not be written on this device")]
    DestinationFailed,
}

impl HydrationError {
    /// What this device can say about the asset after the failed attempt:
    /// never `local`; `remote-only` when the provider state is `synced`,
    /// `unknown` otherwise (HAP-001-R27).
    #[must_use]
    pub const fn availability(&self, provider_state: ProviderState) -> Availability {
        derive_availability(provider_state, false)
    }
}

/// The ports one hydration runs through.
pub struct HydrationPorts<'a> {
    /// Where the bytes come from (the provider's reader).
    pub source: &'a dyn BlobStorePort,
    /// This device's store the verified copy becomes visible in.
    pub destination: &'a dyn BlobStorePort,
    /// The digest and size of the bytes as they stream by.
    pub hasher: &'a dyn ContentHasher,
}

/// Hydrate `record` onto this device. Returns [`Availability::Local`] only
/// after the bytes verified against the record's digest and size and were
/// committed at the destination.
///
/// The destination is staged before the source is opened. If the source
/// cannot be opened, or the bytes do not verify, the staged copy is aborted
/// here. If verification succeeds but the commit fails,
/// [`StagedObject::commit`] has already consumed the staged copy and
/// discarding it is the destination's duty (its contract: "the staged bytes
/// are discarded in that case"); `hydrate` cannot abort it.
///
/// # Errors
///
/// Returns a [`HydrationError`]; nothing is visible at the destination in
/// that case, and [`HydrationError::availability`] gives the observation.
/// [`HydrationError::ObjectMissing`] is permanent until the provider holds
/// the object again; [`HydrationError::ProviderFailed`] is transient and
/// worth retrying. Both leave the asset `remote-only`.
pub fn hydrate(
    record: &CatalogRecord,
    ports: &HydrationPorts<'_>,
) -> Result<Availability, HydrationError> {
    if record.provider.state != ProviderState::Synced {
        return Err(HydrationError::NotSynced);
    }
    let locator = record
        .provider
        .locator
        .as_ref()
        .ok_or(HydrationError::BrokenLocator)?;
    // Stage first: a device that cannot hold the copy fails closed without
    // paying for a provider round trip.
    let staged = ports
        .destination
        .stage(&record.publication_id)
        .map_err(|_| HydrationError::DestinationFailed)?;
    let mut body = match ports.source.open_published_within(locator, record.size) {
        Ok(body) => body,
        Err(error) => {
            staged.abort();
            return Err(match error {
                BlobStoreError::ForeignLocator => HydrationError::BrokenLocator,
                BlobStoreError::NotFound => HydrationError::ObjectMissing,
                // An object larger than the record claims, refused before
                // or during the transfer: the same verdict as an oversize
                // body.
                BlobStoreError::Refused => HydrationError::IntegrityMismatch,
                _ => HydrationError::ProviderFailed,
            });
        }
    };

    let mut tee = Tee::new(&mut *body, staged, record.size);
    let measured = ports.hasher.digest_reader(&mut tee);
    let provider_read_failed = measured.is_err();
    let (staged, fault) = tee.finish(provider_read_failed);
    let verdict = match (measured, fault) {
        (_, Some(Fault::Destination)) => Err(HydrationError::DestinationFailed),
        (_, Some(Fault::Oversize)) => Err(HydrationError::IntegrityMismatch),
        (Err(_), _) => Err(HydrationError::ProviderFailed),
        (Ok((digest, size)), None) if digest == record.digest && size == record.size => Ok(()),
        (Ok(_), None) => Err(HydrationError::IntegrityMismatch),
    };
    match verdict {
        Ok(()) => staged
            .commit()
            .map(|_| Availability::Local)
            .map_err(|_| HydrationError::DestinationFailed),
        Err(error) => {
            staged.abort();
            Err(error)
        }
    }
}

/// What went wrong inside the copy loop, besides the source's own read
/// error (which the hasher surfaces).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Destination,
    Oversize,
}

/// A reader that copies what it yields into the staged object, refusing to
/// pass on more than `limit` + 1 bytes.
struct Tee<'a, 'b> {
    source: &'a mut (dyn Read + 'b),
    staged: Box<dyn StagedObject + 'b>,
    limit: u64,
    seen: u64,
    fault: Option<Fault>,
}

impl<'a, 'b> Tee<'a, 'b> {
    fn new(
        source: &'a mut (dyn Read + 'b),
        staged: Box<dyn StagedObject + 'b>,
        limit: u64,
    ) -> Self {
        Self {
            source,
            staged,
            limit,
            seen: 0,
            fault: None,
        }
    }

    /// Flush the copy and hand it back with the fault, if any. A copy whose
    /// source already failed is not flushed: its failure is the provider's,
    /// and a flush error must not take its place.
    fn finish(mut self, provider_read_failed: bool) -> (Box<dyn StagedObject + 'b>, Option<Fault>) {
        if self.fault.is_none() && !provider_read_failed && self.staged.flush().is_err() {
            self.fault = Some(Fault::Destination);
        }
        (self.staged, self.fault)
    }
}

impl Read for Tee<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let read = self.source.read(buf)?;
        self.seen += read as u64;
        if self.seen > self.limit {
            self.fault = Some(Fault::Oversize);
            return Err(std::io::Error::other("body longer than the record"));
        }
        if self.staged.write_all(&buf[..read]).is_err() {
            self.fault = Some(Fault::Destination);
            return Err(std::io::Error::other("destination write failed"));
        }
        Ok(read)
    }
}
