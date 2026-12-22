use super::*;

/// Address strings taken verbatim from `bitcoin`'s own test suite
/// (`bitcoin-0.32.102/src/address/mod.rs`), so each is a real address of
/// the stated kind rather than something shaped like one.
const MAINNET_P2WPKH: &str = "bc1qvzvkjn4q3nszqxrv3nraga2r822xjty3ykvkuw";
const MAINNET_P2PKH: &str = "132F25rTsvBdp9JzLLBHP5mvGY66i1xdiM";
const MAINNET_P2SH: &str = "33iFwdLuRpW1uK1RTRqsoi8rR4NpDzk66k";
const TESTNETS_P2WSH: &str = "tb1qrp33g0q5c5txsp9arysrx4k6zdkfs4nce4xj0gdcccefvpysxf3q0sl5k7";
const TESTNETS_P2SH: &str = "2N83imGV3gPwBzKJQvWJ7cRUY2SpUyU6A5e";
const TESTNET_P2PKH: &str = "mqkhEMH6NCeYjFybv7pvFC22MFeaNT9AQC";
const REGTEST_P2WPKH: &str = "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl";

#[test]
fn addresses_round_trip_through_display_and_from_str() {
    for address in [
        MAINNET_P2WPKH,
        MAINNET_P2PKH,
        MAINNET_P2SH,
        TESTNETS_P2WSH,
        TESTNETS_P2SH,
        TESTNET_P2PKH,
        REGTEST_P2WPKH,
    ] {
        let parsed = address.parse::<Address>().expect("a valid address");
        assert_eq!(parsed.to_string(), address);
    }
}

#[test]
fn parsing_normalises_case_and_ignores_surrounding_whitespace() {
    // BIP-173 allows an all-uppercase bech32 string, which is what a QR
    // code encoder emits to stay in alphanumeric mode.
    let upper = MAINNET_P2WPKH
        .to_uppercase()
        .parse::<Address>()
        .expect("uppercase bech32 is valid");
    assert_eq!(upper.to_string(), MAINNET_P2WPKH);
    let padded = format!("  {REGTEST_P2WPKH}\n");
    assert_eq!(
        padded.parse::<Address>().expect("trimmed").to_string(),
        REGTEST_P2WPKH
    );
}

#[test]
fn a_malformed_address_is_invalid_input() {
    for rejected in [
        "bcrt1qexampleexampleexampleexampleexampleex",
        "not an address",
        "",
    ] {
        let error = rejected
            .parse::<Address>()
            .expect_err("a malformed address is rejected");
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
    }
}

#[test]
fn compatible_networks_reports_every_network_the_encoding_allows() {
    // Mainnet is the only unambiguous case.
    assert_eq!(
        MAINNET_P2WPKH
            .parse::<Address>()
            .expect("valid")
            .compatible_networks(),
        vec![Network::Bitcoin]
    );
    // A `tb1` address is testnet3, testnet4 or signet, but never regtest,
    // which has its own `bcrt` prefix.
    assert_eq!(
        TESTNETS_P2WSH
            .parse::<Address>()
            .expect("valid")
            .compatible_networks(),
        vec![Network::Testnet, Network::Testnet4, Network::Signet]
    );
    assert_eq!(
        REGTEST_P2WPKH
            .parse::<Address>()
            .expect("valid")
            .compatible_networks(),
        vec![Network::Regtest]
    );
    // A base58 test-family address is valid for all four test networks:
    // they share one version byte. Naming a single network here would be a
    // guess, which is exactly why the accessor returns a set.
    assert_eq!(
        TESTNETS_P2SH
            .parse::<Address>()
            .expect("valid")
            .compatible_networks(),
        vec![
            Network::Testnet,
            Network::Testnet4,
            Network::Signet,
            Network::Regtest
        ]
    );
}

#[test]
fn observed_prefix_is_the_hrp_or_the_base58_version_character() {
    for (address, prefix) in [
        (MAINNET_P2WPKH, "bc"),
        (TESTNETS_P2WSH, "tb"),
        (REGTEST_P2WPKH, "bcrt"),
        (MAINNET_P2PKH, "1"),
        (MAINNET_P2SH, "3"),
        (TESTNET_P2PKH, "m"),
        (TESTNETS_P2SH, "2"),
    ] {
        assert_eq!(
            address.parse::<Address>().expect("valid").observed_prefix(),
            prefix,
            "prefix of {address}"
        );
    }
}
