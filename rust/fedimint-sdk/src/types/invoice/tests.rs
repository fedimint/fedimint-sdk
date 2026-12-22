use super::*;

/// The BOLT11 specification's "coffee beans" vector, 0.025 BTC on mainnet,
/// taken verbatim from `lightning-invoice`'s own test suite.
const MAINNET_25M: &str = "lnbc25m1pvjluezpp5qqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqypqdq5vdhkven9v5sxyetpdeessp5zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygs9q5sqqqqqqqqqqqqqqqpqsq67gye39hfg3zd8rgc80k32tvy9xk2xunwm5lzexnvpx6fd77en8qaq424dxgt56cag2dpt359k3ssyhetktkpqh24jqnjyw6uqd08sgptq44qu";

/// A mainnet invoice with no amount. The specification's own amountless
/// vector predates mandatory payment secrets and no longer parses as a
/// complete invoice, so this one was built once with `InvoiceBuilder` from
/// fixed inputs: secret key `[0x11; 32]`, payment hash `[0x22; 32]`,
/// payment secret `[0x33; 32]`, timestamp 1_700_000_000 s, CLTV delta 144.
const MAINNET_AMOUNTLESS: &str = "lnbc1pj48ugqdq0dehjqctdda6kuaqpp5yg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3qsp5xvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxves9qrsgqcqzyswm4efuu52zkzgrcc35fra9fmvj7s9ppxmej85s83hjkh7crcy9vqlradwalsmq40knf3552panjvlhjlrfazmvs86krxuaygut8v30sq0y0422";

/// A regtest invoice for 100_000 msat, built the same way with payment
/// hash `[0x44; 32]` and payment secret `[0x55; 32]`.
const REGTEST_100_000: &str = "lnbcrt1u1pj48ugqdq2vdhkven9v5pp5g3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zqsp5242424242424242424242424242424242424242424242424242s9qrsgqcqzys2reg4wsryjt5w8z33ugydecgfmgyvtttwa7e0yzlm803z203j9hqspa4lr6m09cd808xkw9uh4sxc8wf3w6k0gaf5zrqm7zhcxug0vqqpdkpja";

#[test]
fn an_invoice_round_trips_through_display_and_from_str() {
    let invoice = MAINNET_25M
        .parse::<Bolt11Invoice>()
        .expect("a valid invoice");
    assert_eq!(invoice.to_string(), MAINNET_25M);
    let padded = format!("  {MAINNET_25M}\n");
    assert_eq!(padded.parse::<Bolt11Invoice>().expect("trimmed"), invoice);
}

#[test]
fn parsing_accepts_a_lightning_scheme_in_any_case() {
    let invoice = MAINNET_25M
        .parse::<Bolt11Invoice>()
        .expect("a valid invoice");
    let upper = MAINNET_25M.to_ascii_uppercase();
    for uri in [
        format!("lightning:{MAINNET_25M}"),
        format!(" LIGHTNING:{upper}\n"),
        format!("Lightning:{MAINNET_25M}"),
    ] {
        let parsed = uri.parse::<Bolt11Invoice>().expect("a lightning: URI");
        assert_eq!(parsed, invoice);
        assert_eq!(parsed.to_string(), MAINNET_25M);
    }
}

#[test]
fn parsing_rejects_a_bitcoin_scheme() {
    // BIP-21 is a URI with an address and query parameters, not a prefix
    // to strip.
    let error = format!("bitcoin:{MAINNET_25M}")
        .parse::<Bolt11Invoice>()
        .expect_err("a bitcoin: URI is not an invoice");
    assert_eq!(error.code, crate::ErrorCode::InvalidInput);
}

#[test]
fn an_invoice_reports_its_amount_in_millisatoshis() {
    assert_eq!(
        MAINNET_25M
            .parse::<Bolt11Invoice>()
            .expect("valid")
            .amount(),
        Some(Amount::from_msats(2_500_000_000))
    );
    assert_eq!(
        REGTEST_100_000
            .parse::<Bolt11Invoice>()
            .expect("valid")
            .amount(),
        Some(Amount::from_msats(100_000))
    );
}

#[test]
fn an_amountless_invoice_reports_no_amount() {
    // This is the accessor an application checks to decline the invoice
    // with a useful message rather than surfacing a failed quote.
    let invoice = MAINNET_AMOUNTLESS
        .parse::<Bolt11Invoice>()
        .expect("a valid amountless invoice");
    assert_eq!(invoice.amount(), None);
    assert_eq!(invoice.to_string(), MAINNET_AMOUNTLESS);
}

#[test]
fn description_is_the_embedded_text() {
    assert_eq!(
        MAINNET_25M
            .parse::<Bolt11Invoice>()
            .expect("valid")
            .description(),
        "coffee beans"
    );
    assert_eq!(
        MAINNET_AMOUNTLESS
            .parse::<Bolt11Invoice>()
            .expect("valid")
            .description(),
        "no amount"
    );
}

#[test]
fn description_is_empty_for_a_hash_description() {
    // No known fixed vector uses a hash description, so this one is built with
    // `InvoiceBuilder` the same way `MAINNET_AMOUNTLESS` above was.
    use fedimint_core::bitcoin::hashes::{Hash, sha256};
    use fedimint_core::secp256k1::{Secp256k1, SecretKey};
    use lightning_invoice::{InvoiceBuilder, PaymentSecret};

    let secp = Secp256k1::new();
    let private_key = SecretKey::from_slice(&[0x11; 32]).expect("a valid secret key");
    let raw = InvoiceBuilder::new(Currency::Regtest)
        .amount_milli_satoshis(1_000)
        .payment_hash(sha256::Hash::hash(&[0x22; 32]))
        .payment_secret(PaymentSecret([0x33; 32]))
        .description_hash(sha256::Hash::hash(b"an out-of-band description"))
        .duration_since_epoch(core::time::Duration::from_secs(1_700_000_000))
        .min_final_cltv_expiry_delta(144)
        .build_signed(|hash| secp.sign_ecdsa_recoverable(hash, &private_key))
        .expect("a valid invoice")
        .to_string();

    let invoice = raw.parse::<Bolt11Invoice>().expect("a valid invoice");
    assert_eq!(invoice.description(), "");
}

#[test]
fn expiry_is_reported_in_epoch_milliseconds() {
    // The vector was created at 1_496_314_658 s with a 3_600 s expiry, so
    // it expired long ago and stays a stable fixture forever.
    let invoice = MAINNET_25M.parse::<Bolt11Invoice>().expect("valid");
    assert_eq!(
        invoice.expires_at(),
        Timestamp::from_epoch_millis(1_496_318_258_000)
    );
    assert!(invoice.is_expired());
    // An expired invoice still parses: expiry is a quote-time refusal, not
    // a parse-time one.
    assert_eq!(
        REGTEST_100_000
            .parse::<Bolt11Invoice>()
            .expect("valid")
            .expires_at(),
        Timestamp::from_epoch_millis(1_700_003_600_000)
    );
}

#[test]
fn network_and_prefix_come_from_the_bolt11_currency() {
    let mainnet = MAINNET_25M.parse::<Bolt11Invoice>().expect("valid");
    assert_eq!(mainnet.network(), Some(Network::Bitcoin));
    assert_eq!(mainnet.observed_prefix(), "bc");

    let regtest = REGTEST_100_000.parse::<Bolt11Invoice>().expect("valid");
    assert_eq!(regtest.network(), Some(Network::Regtest));
    assert_eq!(regtest.observed_prefix(), "bcrt");
}

#[test]
fn a_malformed_invoice_is_invalid_input() {
    for rejected in ["", "lnbcrt1000n1pexample", "not an invoice"] {
        let error = rejected
            .parse::<Bolt11Invoice>()
            .expect_err("a malformed invoice is rejected");
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
    }
}

#[test]
fn a_built_invoice_equals_its_parsed_twin() {
    // A route hint's hop leaves `htlc_minimum_msat` and `htlc_maximum_msat` unset here,
    // exactly as an issuing module does; BOLT11 does not encode either field, and
    // `lightning-invoice` fills both in with defaults on parse, so the built invoice and its
    // parsed twin differ in memory although they encode identically.
    use std::collections::HashSet;

    use fedimint_core::bitcoin::hashes::{Hash, sha256};
    use fedimint_core::secp256k1::{PublicKey, Secp256k1, SecretKey};
    use lightning_invoice::{InvoiceBuilder, PaymentSecret, RouteHint, RouteHintHop, RoutingFees};

    let secp = Secp256k1::new();
    let private_key = SecretKey::from_slice(&[0x11; 32]).expect("a valid secret key");
    let hop = RouteHintHop {
        src_node_id: PublicKey::from_secret_key(&secp, &private_key),
        short_channel_id: 42,
        fees: RoutingFees {
            base_msat: 1,
            proportional_millionths: 1,
        },
        cltv_expiry_delta: 144,
        htlc_minimum_msat: None,
        htlc_maximum_msat: None,
    };
    let built = InvoiceBuilder::new(Currency::Regtest)
        .amount_milli_satoshis(1_000)
        .payment_hash(sha256::Hash::hash(&[0x22; 32]))
        .payment_secret(PaymentSecret([0x33; 32]))
        .description("route hint".to_owned())
        .duration_since_epoch(core::time::Duration::from_secs(1_700_000_000))
        .min_final_cltv_expiry_delta(144)
        .private_route(RouteHint(vec![hop]))
        .build_signed(|hash| secp.sign_ecdsa_recoverable(hash, &private_key))
        .expect("a valid invoice");
    let built = Bolt11Invoice::from_upstream(built);
    let parsed: Bolt11Invoice = built.to_string().parse().expect("the encoding parses back");

    assert_eq!(built, parsed);

    let mut unique = HashSet::new();
    unique.insert(built);
    unique.insert(parsed);
    assert_eq!(unique.len(), 1);
}
