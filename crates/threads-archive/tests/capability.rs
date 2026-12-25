//! Capability-model contract: what the matrix answers for each acquisition
//! mode, that authority ceilings hold, that local constants align with the
//! published social-contract grammars,
//! and that upstream availability never touches local preservation.
//!
//! The contract vocabularies here are copied from `ratatoskr-contracts`
//! `crates/social-contracts/src/vocabulary.rs` at the revision that `Cargo.toml` pins.

use ratatoskr_social_contracts as contracts;
use ratatoskr_threads_archive::capability::{
    AcquisitionMode, NativeSavedSupport, PreservationState, SavedAuthority, SupportStatus,
    UpstreamAvailability, retention_after_observation,
};

/// The `AcquisitionMethod` vocabulary of `ratatoskr-social-contracts`.
const CONTRACT_ACQUISITION_METHODS: [&str; 6] = [
    "official_api",
    "share_extension",
    "browser_extension",
    "sent_link",
    "public_resolution",
    "data_export",
];

/// The `SavedAuthority` vocabulary of `ratatoskr-social-contracts`.
const CONTRACT_SAVED_AUTHORITIES: [&str; 3] = [
    "explicit_user_capture",
    "export_observation",
    "authoritative_platform_state",
];

/// The copies above can go stale, so every local value is read with the types of the pinned crate.
#[test]
fn the_pinned_contract_reads_every_local_value() {
    for mode in AcquisitionMode::ALL {
        let capability = mode.capability();
        for method in capability.wire_methods() {
            let read = serde_json::from_value::<contracts::AcquisitionMethod>((*method).into());
            assert!(read.is_ok(), "{method}: {read:?}");
        }
        let authority = capability.authority_ceiling.wire_value();
        let read = serde_json::from_value::<contracts::SavedAuthority>(authority.into());
        assert!(read.is_ok(), "{authority}: {read:?}");
    }
}

/// The documented matrix row for one mode: wire methods plus authority ceiling.
#[derive(Debug)]
struct Expected {
    mode: AcquisitionMode,
    wire_methods: &'static [&'static str],
    ceiling: SavedAuthority,
}

fn documented_matrix() -> [Expected; 4] {
    use AcquisitionMode::{DataExport, ExplicitCapture, OwnAccountSync, PublicResolution};
    use SavedAuthority::{
        AuthoritativePlatformState as Authoritative, ExplicitUserCapture as Explicit,
        ExportObservation as Export,
    };
    [
        Expected {
            mode: ExplicitCapture,
            wire_methods: &["share_extension", "browser_extension", "sent_link"],
            ceiling: Explicit,
        },
        Expected {
            mode: PublicResolution,
            wire_methods: &["public_resolution"],
            ceiling: Explicit,
        },
        Expected {
            mode: OwnAccountSync,
            wire_methods: &["official_api"],
            ceiling: Authoritative,
        },
        Expected {
            mode: DataExport,
            wire_methods: &["data_export"],
            ceiling: Export,
        },
    ]
}

#[test]
fn each_mode_resolves_to_its_documented_capability() {
    let mut seen: Vec<AcquisitionMode> = Vec::new();
    for expected in documented_matrix() {
        let capability = expected.mode.capability();
        assert_eq!(capability.authority_ceiling, expected.ceiling);

        let mut produced = capability.wire_methods().to_vec();
        produced.sort_unstable();
        let mut documented = expected.wire_methods.to_vec();
        documented.sort_unstable();
        assert_eq!(
            produced, documented,
            "wire vocabulary mismatch for {expected:?}"
        );

        seen.push(expected.mode);
    }
    let mut inventory = AcquisitionMode::ALL.to_vec();
    inventory.sort_unstable();
    seen.sort_unstable();
    assert_eq!(
        inventory, seen,
        "the mode inventory is exactly the four documented modes"
    );
}

#[test]
fn only_implemented_lanes_claim_support() {
    assert_eq!(
        AcquisitionMode::PublicResolution.capability().status,
        SupportStatus::NotSupported,
        "nobody asks the provider about a captured post"
    );
    let supported = AcquisitionMode::ALL
        .iter()
        .filter(|mode| mode.capability().status == SupportStatus::Supported)
        .count();
    assert_eq!(
        supported, 3,
        "exactly explicit capture, own-account sync, and Data Export may claim support today"
    );
}

#[test]
fn native_saved_list_synchronization_reports_not_supported_with_reason() {
    let saved: NativeSavedSupport = native_saved_support();
    assert_eq!(
        saved.status,
        SupportStatus::NotSupported,
        "no supported provider surface exposes the personal Saved list"
    );
    assert!(
        saved.reason.contains("no supported"),
        "the reason must state the provider limitation: {:?}",
        saved.reason
    );
}

/// Lookup helper so the test above reads against the constant's type.
fn native_saved_support() -> NativeSavedSupport {
    ratatoskr_threads_archive::capability::NATIVE_SAVED_LIST_SYNC
}

#[test]
fn only_own_account_sync_reaches_authoritative_platform_state() {
    for expected in documented_matrix() {
        let ceiling = expected.mode.capability().authority_ceiling;
        if expected.mode == AcquisitionMode::OwnAccountSync {
            assert_eq!(ceiling, SavedAuthority::AuthoritativePlatformState);
        } else {
            assert_ne!(
                ceiling,
                SavedAuthority::AuthoritativePlatformState,
                "{expected:?} must never reach authoritative platform state"
            );
        }
    }
}

#[test]
fn local_method_set_equals_the_contract_vocabulary() {
    let mut owned: Vec<(&str, usize)> = Vec::new();
    for mode in AcquisitionMode::ALL {
        for method in mode.capability().wire_methods() {
            match owned.iter_mut().find(|(name, _)| *name == *method) {
                Some((_, count)) => *count += 1,
                None => owned.push((method, 1)),
            }
        }
    }

    let mut local = owned.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    local.sort_unstable();

    let mut expected = CONTRACT_ACQUISITION_METHODS.to_vec();
    expected.sort_unstable();

    assert_eq!(
        local, expected,
        "the local method set must be exactly the contract vocabulary"
    );
    for (name, count) in owned {
        assert_eq!(
            count, 1,
            "{name} must be produced by exactly one acquisition mode"
        );
    }
}

#[test]
fn reachable_saved_authority_set_equals_the_contract_vocabulary() {
    let mut authorities = AcquisitionMode::ALL
        .iter()
        .map(|mode| mode.capability().authority_ceiling.wire_value())
        .collect::<Vec<_>>();
    authorities.sort_unstable();
    authorities.dedup();

    let mut contract_authorities = CONTRACT_SAVED_AUTHORITIES.to_vec();
    contract_authorities.sort_unstable();

    assert_eq!(
        authorities, contract_authorities,
        "the reachable authority set must equal the contract vocabulary"
    );
}

#[test]
fn upstream_availability_wire_values_match_the_documented_schema_vocabulary() {
    let wire: Vec<&str> = UpstreamAvailability::ALL
        .iter()
        .map(|value| value.wire_value())
        .collect();
    assert_eq!(
        wire,
        [
            "active",
            "deleted",
            "private_or_inaccessible",
            "author_unavailable",
            "temporarily_unavailable",
            "unknown",
        ],
        "the availability vocabulary mirrors the posts.upstream_status and \
         posts.upstream_status CHECK values value for value"
    );
}

#[test]
fn applying_any_observation_changes_no_preservation_state() {
    for current in PreservationState::ALL {
        for observed in UpstreamAvailability::ALL {
            assert_eq!(
                retention_after_observation(current, observed),
                current,
                "observing {observed:?} must not change {current:?}"
            );
        }
    }
}
