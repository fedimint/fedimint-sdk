use super::*;
use crate::ErrorCode;

/// The upstream dummy federation id: 32 bytes of `0x2a`, printed as hex.
const TEST_FEDERATION_ID: &str = "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a";

#[test]
fn builder_debug_redacts_the_mnemonic() {
    // The builder must be printable without the phrase escaping into a
    // log line; only whether one is present may show.
    let builder = Sdk::builder();
    let rendered = format!("{builder:?}");
    assert!(rendered.contains("mnemonic"));
    assert!(rendered.contains("None"));

    // The canonical all-zero-entropy BIP-39 phrase, the same fixture
    // `types::mnemonic`'s own tests use.
    const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                              abandon abandon abandon about";
    let mnemonic = PHRASE.parse::<Mnemonic>().expect("a valid phrase");
    let rendered = format!("{:?}", Sdk::builder().mnemonic(mnemonic));
    assert!(!rendered.contains("abandon"));
    #[cfg(not(feature = "extension-api"))]
    let expected = "SdkBuilder { storage: None, mnemonic: Some(<redacted>) }";
    #[cfg(feature = "extension-api")]
    let expected = "SdkBuilder { storage: None, mnemonic: Some(<redacted>), extensions: 0 }";
    assert_eq!(rendered, expected);
}

#[test]
fn a_client_that_cannot_open_is_a_storage_fault_only_when_its_state_is_at_fault() {
    use fedimint_core::encoding::DecodeError;

    for storage_fault in [
        ClientBuildError::DatabaseNotInitialized,
        ClientBuildError::DatabaseAlreadyInitialized,
        ClientBuildError::SecretMismatch,
    ] {
        assert_eq!(
            build_error_code(&storage_fault),
            ErrorCode::Storage,
            "{storage_fault}"
        );
    }

    let config_decode = ClientBuildError::ConfigDecode(DecodeError::from_str("garbled"));
    assert_eq!(
        build_error_code(&config_decode),
        ErrorCode::StorageCorrupt,
        "{config_decode}"
    );

    let module_init = ClientBuildError::ModuleInit {
        kind: fedimint_core::core::ModuleKind::from_static_str("mint"),
        instance_id: 1,
        source: ClientModuleError::other("the module refused"),
    };
    assert_eq!(build_error_code(&module_init), ErrorCode::Internal);
    assert_eq!(
        build_error_code(&ClientBuildError::AlreadyStopped),
        ErrorCode::Internal
    );
}

#[test]
fn a_module_that_could_not_reach_the_federation_is_the_federation_being_unreachable() {
    // What a module reports when the request it makes of the federation fails.
    let no_answer = || {
        ClientModuleError::other(FederationError {
            method: "recovery_count".to_owned(),
            params: serde_json::Value::Null,
            general: None,
            peer_errors: BTreeMap::new(),
        })
    };
    let kind = || fedimint_core::core::ModuleKind::from_static_str("mintv2");

    let preparing = ClientBuildError::ModuleRecoveryPrepare {
        kind: kind(),
        instance_id: 1,
        source: no_answer(),
    };
    assert_eq!(
        build_error_code(&preparing),
        ErrorCode::FederationUnreachable
    );
    let initialising = ClientBuildError::ModuleInit {
        kind: kind(),
        instance_id: 1,
        source: no_answer(),
    };
    assert_eq!(
        build_error_code(&initialising),
        ErrorCode::FederationUnreachable
    );

    // Any other failure of the same step is the module's own.
    let refused = ClientBuildError::ModuleRecoveryPrepare {
        kind: kind(),
        instance_id: 1,
        source: ClientModuleError::other("the module refused"),
    };
    assert_eq!(build_error_code(&refused), ErrorCode::Internal);
}

#[test]
fn a_quarantine_carries_the_code_to_branch_on() {
    // The point of the status is that an application learns *why* a
    // federation is unavailable without provoking an error, so the
    // code has to be readable straight off the value. The diagnosis
    // carries the same envelope an `Error` would, so the modules that
    // conflict are too.
    let status = FederationStatus::Quarantined {
        diagnostic: Diagnostic::with_details(
            ErrorCode::UnsupportedFederation,
            "modules mint=v1, ln=v2",
            crate::ErrorDetails::MixedModuleGenerations {
                modules: vec![
                    crate::ModuleGeneration::new("mint", 1),
                    crate::ModuleGeneration::new("ln", 2),
                ],
            },
        ),
    };
    match &status {
        FederationStatus::Quarantined { diagnostic } => {
            assert_eq!(diagnostic.code, ErrorCode::UnsupportedFederation);
            match diagnostic.detail() {
                Some(crate::ErrorDetails::MixedModuleGenerations { modules }) => {
                    let named: Vec<(&str, u32)> = modules
                        .iter()
                        .map(|module| (module.kind.as_str(), module.generation))
                        .collect();
                    assert_eq!(named, vec![("mint", 1), ("ln", 2)]);
                }
                other => panic!("expected the conflicting modules, got {other:?}"),
            }
        }
        other => panic!("expected a quarantine, got {other:?}"),
    }
}

#[test]
fn statuses_distinguish_deliberate_closure_from_quarantine() {
    // These two are both "stored, intact, not running" and differ only
    // in whether a later build retries. Collapsing them would lose the
    // difference between a wallet the user left and one that broke.
    assert_ne!(
        FederationStatus::Closed,
        FederationStatus::Quarantined {
            diagnostic: Diagnostic::new(ErrorCode::FederationUnreachable, ""),
        }
    );
}

#[test]
fn a_committed_erase_is_a_listable_state_of_its_own() {
    // `Forgetting` is what `stored_federations` shows for a federation
    // whose erase is committed but unfinished, so the listing record
    // has to be able to carry it. It must also stay distinguishable
    // from the "stored and intact" states an application offers a
    // reconnect for, and from the `Forgotten` notification that drops
    // the row.
    let info = FederationInfo {
        id: TEST_FEDERATION_ID.parse().expect("a valid federation id"),
        name: Some("Test Federation".to_owned()),
        network: Network::Regtest,
        status: FederationStatus::Forgetting,
    };
    assert_eq!(info.status, FederationStatus::Forgetting);
    assert_ne!(FederationStatus::Forgetting, FederationStatus::Closed);
    assert_ne!(FederationStatus::Forgetting, FederationStatus::Forgotten);
}

#[test]
fn a_stored_federation_is_describable_without_a_live_handle() {
    // The listing record must be constructible for a federation that
    // has no handle at all, that is the case it exists for.
    let info = FederationInfo {
        id: TEST_FEDERATION_ID.parse().expect("a valid federation id"),
        name: Some("Test Federation".to_owned()),
        network: Network::Regtest,
        status: FederationStatus::Closed,
    };
    assert_eq!(info.status, FederationStatus::Closed);
    assert_eq!(info.clone(), info);
}

#[cfg(not(target_family = "wasm"))]
mod building;
