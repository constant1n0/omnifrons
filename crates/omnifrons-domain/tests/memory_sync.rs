//! The Git Sync memory continuity derivation (RSP-001 Profile A, delivery 1).

use omnifrons_domain::memory_sync::{
    ChunkId, ContinuityReason, ContinuityState, EngramVersion, ManifestState, MemoryContinuity,
    MemoryPosture, MemoryProbe, SyncStatusCounts, derive_memory_continuity,
    is_supported_engram_version, reading_is_reusable,
};

const SUPPORTED: EngramVersion = EngramVersion {
    major: 3,
    minor: 7,
    patch: 2,
};

fn counts(pending: u64) -> SyncStatusCounts {
    SyncStatusCounts {
        local_chunks: 4,
        remote_chunks: 4 + pending,
        pending_import: pending,
    }
}

fn read(
    version: Option<EngramVersion>,
    manifest: ManifestState,
    status: Option<SyncStatusCounts>,
) -> MemoryProbe {
    MemoryProbe::Read {
        version,
        manifest,
        status,
    }
}

fn derived(probe: MemoryProbe) -> (ContinuityState, ContinuityReason) {
    let c = derive_memory_continuity(probe);
    (c.state(), c.reason())
}

#[test]
fn not_configured_is_uncertain() {
    assert_eq!(
        derived(MemoryProbe::NotConfigured),
        (ContinuityState::Uncertain, ContinuityReason::NotConfigured)
    );
}

#[test]
fn unapproved_binary_is_uncertain() {
    assert_eq!(
        derived(MemoryProbe::BinaryUnapproved),
        (
            ContinuityState::Uncertain,
            ContinuityReason::BinaryUnapproved
        )
    );
}

#[test]
fn unsupported_version_wins_over_a_conflicted_manifest() {
    let v = EngramVersion {
        major: 3,
        minor: 8,
        patch: 0,
    };
    assert_eq!(
        derived(read(Some(v), ManifestState::Conflicted, Some(counts(2)))),
        (
            ContinuityState::Uncertain,
            ContinuityReason::EngramVersionUnsupported
        )
    );
}

#[test]
fn unsupported_version_wins_over_pending_import_and_a_failed_status() {
    let v = EngramVersion {
        major: 4,
        minor: 7,
        patch: 0,
    };
    assert_eq!(
        derived(read(Some(v), ManifestState::Present, Some(counts(3)))).1,
        ContinuityReason::EngramVersionUnsupported
    );
    assert_eq!(
        derived(read(Some(v), ManifestState::Present, None)).1,
        ContinuityReason::EngramVersionUnsupported
    );
}

#[test]
fn conflicted_manifest_wins_over_a_failed_status_read() {
    assert_eq!(
        derived(read(Some(SUPPORTED), ManifestState::Conflicted, None)),
        (
            ContinuityState::Conflicted,
            ContinuityReason::ManifestConflict
        )
    );
}

#[test]
fn conflicted_manifest_wins_over_an_unreadable_version() {
    assert_eq!(
        derived(read(None, ManifestState::Conflicted, None)).0,
        ContinuityState::Conflicted
    );
}

#[test]
fn conflicted_manifest_wins_over_pending_import() {
    assert_eq!(
        derived(read(
            Some(SUPPORTED),
            ManifestState::Conflicted,
            Some(counts(5))
        ))
        .0,
        ContinuityState::Conflicted
    );
}

#[test]
fn failed_status_read_is_uncertain() {
    assert_eq!(
        derived(read(Some(SUPPORTED), ManifestState::Present, None)),
        (
            ContinuityState::Uncertain,
            ContinuityReason::StatusUnreadable
        )
    );
    assert_eq!(
        derived(read(Some(SUPPORTED), ManifestState::Absent, None)).1,
        ContinuityReason::StatusUnreadable
    );
}

#[test]
fn unreadable_version_is_a_status_failure_not_an_unsupported_version() {
    assert_eq!(
        derived(read(None, ManifestState::Present, Some(counts(0)))),
        (
            ContinuityState::Uncertain,
            ContinuityReason::StatusUnreadable
        )
    );
}

#[test]
fn pending_import_is_stale() {
    assert_eq!(
        derived(read(
            Some(SUPPORTED),
            ManifestState::Present,
            Some(counts(1))
        )),
        (ContinuityState::Stale, ContinuityReason::PendingImport)
    );
}

#[test]
fn pending_import_without_a_manifest_is_still_stale() {
    assert_eq!(
        derived(read(
            Some(SUPPORTED),
            ManifestState::Absent,
            Some(counts(2))
        ))
        .0,
        ContinuityState::Stale
    );
}

#[test]
fn nothing_pending_is_never_claimed_current_in_delivery_one() {
    for manifest in [ManifestState::Absent, ManifestState::Present] {
        let c = derive_memory_continuity(read(Some(SUPPORTED), manifest, Some(counts(0))));
        assert_eq!(c.state(), ContinuityState::Uncertain);
        assert_eq!(c.reason(), ContinuityReason::ExportUnproven);
        assert!(c.watermark().is_none());
    }
}

#[test]
fn delivery_one_never_derives_the_delivery_two_states() {
    let manifests = [
        ManifestState::Absent,
        ManifestState::Present,
        ManifestState::Conflicted,
    ];
    let versions = [
        None,
        Some(SUPPORTED),
        Some(EngramVersion {
            major: 3,
            minor: 8,
            patch: 0,
        }),
    ];
    let statuses = [None, Some(counts(0)), Some(counts(2))];
    for m in manifests {
        for v in versions {
            for s in statuses {
                let c = derive_memory_continuity(read(v, m, s));
                assert!(!matches!(
                    c.state(),
                    ContinuityState::Current
                        | ContinuityState::Offline
                        | ContinuityState::PublicationPending
                        | ContinuityState::AuthorityConflict
                ));
                assert_eq!(c.posture(), MemoryPosture::Manual);
                assert!(c.watermark().is_none());
            }
        }
    }
}

#[test]
fn state_tokens_round_trip() {
    let pairs = [
        (ContinuityState::Current, "current"),
        (ContinuityState::Stale, "stale"),
        (ContinuityState::PublicationPending, "publication-pending"),
        (ContinuityState::Offline, "offline"),
        (ContinuityState::Conflicted, "conflicted"),
        (ContinuityState::AuthorityConflict, "authority-conflict"),
        (ContinuityState::Uncertain, "uncertain"),
    ];
    for (state, token) in pairs {
        assert_eq!(state.as_str(), token);
        assert_eq!(ContinuityState::parse(token), Some(state));
    }
}

#[test]
fn reason_tokens_round_trip() {
    let pairs = [
        (ContinuityReason::NotConfigured, "not-configured"),
        (ContinuityReason::BinaryUnapproved, "binary-unapproved"),
        (
            ContinuityReason::EngramVersionUnsupported,
            "engram-version-unsupported",
        ),
        (ContinuityReason::StatusUnreadable, "status-unreadable"),
        (ContinuityReason::ManifestConflict, "manifest-conflict"),
        (ContinuityReason::PendingImport, "pending-import"),
        (ContinuityReason::ExportUnproven, "export-unproven"),
        (ContinuityReason::RemoteUnreachable, "remote-unreachable"),
        (ContinuityReason::ExportNotPublished, "export-not-published"),
        (ContinuityReason::WatermarkPublished, "watermark-published"),
        (ContinuityReason::PublicRemote, "public-remote"),
    ];
    for (reason, token) in pairs {
        assert_eq!(reason.as_str(), token);
        assert_eq!(ContinuityReason::parse(token), Some(reason));
    }
}

#[test]
fn posture_token_round_trips() {
    assert_eq!(MemoryPosture::Manual.as_str(), "manual");
    assert_eq!(MemoryPosture::parse("manual"), Some(MemoryPosture::Manual));
}

#[test]
fn unknown_tokens_are_rejected() {
    for bad in [
        "",
        "Current",
        " current",
        "current ",
        "publication_pending",
        "fresh",
        "continuous",
    ] {
        assert_eq!(ContinuityState::parse(bad), None, "{bad:?}");
    }
    for bad in ["", "Pending-Import", "pending_import", "no-sync-profile"] {
        assert_eq!(ContinuityReason::parse(bad), None, "{bad:?}");
    }
    assert_eq!(MemoryPosture::parse("continuous"), None);
    assert_eq!(MemoryPosture::parse("Manual"), None);
}

#[test]
fn chunk_id_accepts_eight_lowercase_hex_characters() {
    let id = ChunkId::parse("0a1b2c3d").expect("valid chunk id");
    assert_eq!(id.as_str(), "0a1b2c3d");
    assert_eq!(id.to_string(), "0a1b2c3d");
}

#[test]
fn chunk_id_rejects_everything_else() {
    for bad in [
        "",
        "0a1b2c3",
        "0a1b2c3d4",
        "0A1B2C3D",
        "0a1b2c3g",
        " 0a1b2c3",
        "0a1b2c3d\n",
        "../a1b2c",
    ] {
        assert!(ChunkId::parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn current_carries_its_watermark() {
    let id = ChunkId::parse("deadbeef").expect("valid chunk id");
    let c = MemoryContinuity::current(id.clone());
    assert_eq!(c.state(), ContinuityState::Current);
    assert_eq!(c.reason(), ContinuityReason::WatermarkPublished);
    assert_eq!(c.watermark(), Some(&id));
    assert_eq!(c.posture(), MemoryPosture::Manual);
}

#[test]
fn a_state_without_a_watermark_cannot_be_current() {
    assert!(
        MemoryContinuity::without_watermark(
            ContinuityState::Current,
            ContinuityReason::WatermarkPublished
        )
        .is_err()
    );
    let c = MemoryContinuity::without_watermark(
        ContinuityState::Stale,
        ContinuityReason::PendingImport,
    )
    .expect("stale needs no watermark");
    assert_eq!(c.state(), ContinuityState::Stale);
    assert!(c.watermark().is_none());
}

#[test]
fn engram_3_7_x_is_the_supported_range() {
    let v = |major, minor, patch| EngramVersion {
        major,
        minor,
        patch,
    };
    assert!(!is_supported_engram_version(v(3, 6, 99)));
    assert!(is_supported_engram_version(v(3, 7, 0)));
    assert!(is_supported_engram_version(v(3, 7, 2)));
    assert!(is_supported_engram_version(v(3, 7, 99)));
    assert!(!is_supported_engram_version(v(3, 8, 0)));
    assert!(!is_supported_engram_version(v(4, 7, 0)));
    assert!(!is_supported_engram_version(v(2, 7, 0)));
}

#[test]
fn a_reading_is_reusable_up_to_and_including_24_hours() {
    let day = 24 * 60 * 60;
    assert!(reading_is_reusable(1_000, 1_000));
    assert!(reading_is_reusable(1_000, 1_000 + day - 1));
    assert!(reading_is_reusable(1_000, 1_000 + day));
    assert!(!reading_is_reusable(1_000, 1_000 + day + 1));
}

#[test]
fn a_reading_from_the_future_is_never_reused() {
    assert!(!reading_is_reusable(2_000, 1_000));
}
