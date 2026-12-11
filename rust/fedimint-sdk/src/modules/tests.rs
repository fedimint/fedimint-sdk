use super::*;

fn kinds(list: &[&str]) -> Vec<String> {
    list.iter().map(|kind| (*kind).to_owned()).collect()
}

#[cfg(feature = "v1-modules")]
#[test]
fn an_all_v1_federation_is_generation_one() {
    let found = check_generation(&kinds(&["ln", "meta", "mint", "wallet"]))
        .expect("an all-v1 federation is accepted");
    assert_eq!(found, Some(1));
}

#[test]
fn an_all_v2_federation_is_generation_two() {
    let found = check_generation(&kinds(&["lnv2", "meta", "mintv2", "walletv2"]))
        .expect("an all-v2 federation is accepted");
    assert_eq!(found, Some(2));
}

#[test]
fn a_federation_with_no_generation_bearing_module_is_accepted() {
    // The rule is about disagreement, not about presence: a federation running
    // only modules that declare no generation has nothing to disagree about.
    let found = check_generation(&kinds(&["meta", "somethingelse"]))
        .expect("a generation-less federation is accepted");
    assert_eq!(found, None);
}

#[test]
fn mixing_lightning_generations_names_both_sides() {
    // This is the shape devimint's own wasm test stands up: `ln` alongside
    // `lnv2`. The error has to name the conflict so an application can show
    // it without parsing the message.
    let err = check_generation(&kinds(&["ln", "lnv2", "meta", "mint", "wallet"]))
        .expect_err("a mixed federation is refused");
    assert_eq!(err.code, crate::ErrorCode::UnsupportedFederation);
    match err.detail() {
        Some(crate::ErrorDetails::MixedModuleGenerations { modules }) => {
            let named: Vec<(&str, u32)> = modules
                .iter()
                .map(|module| (module.kind.as_str(), module.generation))
                .collect();
            assert_eq!(
                named,
                vec![("ln", 1), ("mint", 1), ("wallet", 1), ("lnv2", 2)]
            );
        }
        other => panic!("expected the conflicting modules, got {other:?}"),
    }
}

#[cfg(not(feature = "v1-modules"))]
#[test]
fn without_the_v1_modules_an_all_v1_federation_is_refused_and_nothing_else_changes() {
    let err = check_generation(&kinds(&["ln", "meta", "mint", "wallet"]))
        .expect_err("an all-v1 federation is refused");
    assert_eq!(err.code, ErrorCode::UnsupportedFederation);
    // Nothing conflicts, so there are no modules to name.
    assert_eq!(err.detail(), None);
    assert!(err.message.contains("`v1-modules`"), "{}", err.message);

    let found = check_generation(&kinds(&["lnv2", "meta", "mintv2", "walletv2"]))
        .expect("an all-v2 federation is accepted");
    assert_eq!(found, Some(2));
    let found = check_generation(&kinds(&["meta", "somethingelse"]))
        .expect("a generation-less federation is accepted");
    assert_eq!(found, None);

    let err = check_generation(&kinds(&["ln", "lnv2", "meta", "mint", "wallet"]))
        .expect_err("a mixed federation is refused");
    assert_eq!(err.code, ErrorCode::UnsupportedFederation);
    match err.detail() {
        Some(crate::ErrorDetails::MixedModuleGenerations { modules }) => {
            let named: Vec<(&str, u32)> = modules
                .iter()
                .map(|module| (module.kind.as_str(), module.generation))
                .collect();
            assert_eq!(
                named,
                vec![("ln", 1), ("mint", 1), ("wallet", 1), ("lnv2", 2)]
            );
        }
        other => panic!("expected the conflicting modules, got {other:?}"),
    }
}

#[test]
fn capabilities_follow_either_generation_of_each_family() {
    assert_eq!(
        capabilities_of(&kinds(&["ln", "meta", "mint", "wallet"])),
        Capabilities {
            ecash: true,
            lightning: true,
            onchain: true,
            #[cfg(feature = "multisig")]
            multisig: false
        }
    );
    assert_eq!(
        capabilities_of(&kinds(&["lnv2", "mintv2", "walletv2"])),
        Capabilities {
            ecash: true,
            lightning: true,
            onchain: true,
            #[cfg(feature = "multisig")]
            multisig: false
        }
    );
    assert_eq!(
        capabilities_of(&kinds(&["meta"])),
        Capabilities {
            ecash: false,
            lightning: false,
            onchain: false,
            #[cfg(feature = "multisig")]
            multisig: false
        }
    );
    assert_eq!(
        capabilities_of(&kinds(&["mint"])),
        Capabilities {
            ecash: true,
            lightning: false,
            onchain: false,
            #[cfg(feature = "multisig")]
            multisig: false
        }
    );
}

#[test]
fn the_registry_carries_every_kind_this_build_speaks() {
    let inits = module_inits();
    let present: Vec<String> = inits.kinds().iter().map(ToString::to_string).collect();
    #[cfg(feature = "v1-modules")]
    assert_eq!(
        present,
        vec!["ln", "lnv2", "meta", "mint", "mintv2", "wallet", "walletv2"]
    );
    #[cfg(not(feature = "v1-modules"))]
    assert_eq!(present, vec!["lnv2", "meta", "mintv2", "walletv2"]);
}

#[cfg(feature = "extension-api")]
#[test]
fn an_extension_module_of_a_new_kind_is_attached() {
    use fedimint_client::module_init::DynClientModuleInit;

    let inits = with_new_kinds(
        &ModuleInitRegistry::new(),
        vec![DynClientModuleInit::from(
            fedimint_mintv2_client::MintClientInit,
        )],
    )
    .expect("a kind the registry does not have is attached");
    let present: Vec<String> = inits.kinds().iter().map(ToString::to_string).collect();
    assert_eq!(present, vec!["mintv2"]);
}

#[cfg(feature = "extension-api")]
#[test]
fn an_extension_module_of_a_registered_kind_is_refused() {
    use fedimint_client::module_init::DynClientModuleInit;

    // `ModuleInitRegistry::attach` panics on a duplicate kind, and a release build aborts on
    // a panic, so the refusal has to come first.
    let err = with_new_kinds(
        &module_inits(),
        vec![DynClientModuleInit::from(
            fedimint_mintv2_client::MintClientInit,
        )],
    )
    .expect_err("a kind the SDK ships is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("mint"), "{}", err.message);
}

#[test]
fn a_wallet_less_federation_takes_its_network_from_lightning() {
    // A mint + ln federation is one the contract still has to describe: `onchain()` is an
    // `Option` and `Capabilities.onchain` may be false, so the lightning module's own
    // configuration is where the network comes from rather than a reason to refuse.
    let network = network_from_candidates(&[("ln", fedimint_core::bitcoin::Network::Signet)])
        .expect("a federation with no wallet module is accepted");
    assert_eq!(network, Network::Signet);
}

#[test]
fn a_wallet_module_is_the_source_when_there_is_one() {
    // `network_of` collects the wallet kinds first, so a federation running a wallet
    // alongside a lightning module is read from the wallet.
    let network = network_from_candidates(&[
        ("wallet", fedimint_core::bitcoin::Network::Regtest),
        ("ln", fedimint_core::bitcoin::Network::Regtest),
    ])
    .expect("a federation with a wallet module is accepted");
    assert_eq!(network, Network::Regtest);
}

#[test]
fn a_mint_only_federation_has_no_network_to_read() {
    // Nothing in a mint configuration names a chain, so this is the one shape left that is
    // refused rather than described.
    let err = network_from_candidates(&[]).expect_err("a federation naming no network is refused");
    assert_eq!(err.code, crate::ErrorCode::UnsupportedFederation);
}

#[test]
fn modules_that_disagree_about_the_network_are_refused() {
    let err = network_from_candidates(&[
        ("wallet", fedimint_core::bitcoin::Network::Bitcoin),
        ("ln", fedimint_core::bitcoin::Network::Testnet),
    ])
    .expect_err("a federation whose modules disagree is refused");
    assert_eq!(err.code, crate::ErrorCode::UnsupportedFederation);
}
