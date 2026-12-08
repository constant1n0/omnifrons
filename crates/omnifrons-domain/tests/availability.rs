//! Per-device availability (HAP-001-R27; target-architecture.md invariant
//! 12): `local` only when the bytes were verified by digest on this device,
//! `remote-only` when the provider state is `synced` and they were not,
//! `unknown` otherwise. Never inferred from a record or from the provider
//! state alone.

use omnifrons_domain::publication::{Availability, ProviderState, derive_availability};

#[test]
fn verified_bytes_on_this_device_are_local_whatever_the_provider_state() {
    for state in ProviderState::ALL {
        assert_eq!(
            derive_availability(state, true),
            Availability::Local,
            "verified on this device is local even when the provider is {state:?}"
        );
    }
}

#[test]
fn unverified_bytes_of_a_synced_record_are_remote_only() {
    assert_eq!(
        derive_availability(ProviderState::Synced, false),
        Availability::RemoteOnly
    );
}

#[test]
fn unverified_bytes_of_a_record_that_is_not_synced_are_unknown() {
    for state in [
        ProviderState::Pending,
        ProviderState::Failed,
        ProviderState::Unavailable,
    ] {
        assert_eq!(
            derive_availability(state, false),
            Availability::Unknown,
            "{state:?} without a verification on this device is unknown"
        );
    }
}

#[test]
fn availability_tokens_round_trip_and_unknown_tokens_are_refused() {
    let tokens: Vec<_> = Availability::ALL.iter().map(Availability::as_str).collect();
    assert_eq!(tokens, ["local", "remote-only", "unknown"]);
    for availability in Availability::ALL {
        assert_eq!(
            Availability::parse(availability.as_str()),
            Some(availability)
        );
    }
    assert_eq!(Availability::parse("Local"), None);
    assert_eq!(Availability::parse("remote_only"), None);
    assert_eq!(Availability::parse(""), None);
}
