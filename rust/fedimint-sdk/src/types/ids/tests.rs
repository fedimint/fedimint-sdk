use super::*;

/// `FederationId::dummy()` upstream is 32 bytes of `0x2a`, and a
/// federation id prints forward-order lowercase hex.
const FEDERATION_ID: &str = "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a";
/// 64 hex zeros: a well-formed operation id, transaction id and preimage
/// alike, and the value the crate's own fixtures already used.
const ZEROS: &str = "0000000000000000000000000000000000000000000000000000000000000000";
/// The compressed public key from `secp256k1`'s own test suite.
const GATEWAY_ID: &str = "0218845781f631c48f1c9709e23092067d06837f30aa0cd0544ac887fe91ddd166";
/// The same key, uncompressed. It is the same key, so it parses, but
/// `Display` always writes the compressed spelling.
const GATEWAY_ID_UNCOMPRESSED: &str = "0418845781f631c48f1c9709e23092067d06837f30aa0cd0544ac887fe91ddd16684B84DB303A340CD7D6823EE88174747D12A67D2F8F2F9BA40846EE5EE7A44F6";

#[test]
fn ids_round_trip_through_display_and_from_str() {
    let federation = FEDERATION_ID
        .parse::<FederationId>()
        .expect("a valid federation id");
    assert_eq!(federation.to_string(), FEDERATION_ID);

    let operation = ZEROS.parse::<OperationId>().expect("a valid operation id");
    assert_eq!(operation.to_string(), ZEROS);

    let gateway = GATEWAY_ID.parse::<GatewayId>().expect("a valid gateway id");
    assert_eq!(gateway.to_string(), GATEWAY_ID);

    let txid = ZEROS.parse::<Txid>().expect("a valid transaction id");
    assert_eq!(txid.to_string(), ZEROS);
}

#[test]
fn parsing_accepts_uppercase_hex_and_normalises_to_lowercase() {
    // Hex read off a block explorer or a log is routinely uppercase, and
    // the canonical form the SDK writes is lowercase.
    assert_eq!(
        FEDERATION_ID
            .to_uppercase()
            .parse::<FederationId>()
            .expect("valid")
            .to_string(),
        FEDERATION_ID
    );
    let upper = "AABBCCDDEEFF00112233445566778899AABBCCDDEEFF001122334455667788AA";
    assert_eq!(
        upper.parse::<OperationId>().expect("valid").to_string(),
        upper.to_lowercase()
    );
    assert_eq!(
        upper.parse::<Txid>().expect("valid").to_string(),
        upper.to_lowercase()
    );
}

#[test]
fn parsing_ignores_surrounding_whitespace() {
    let padded = format!("  {FEDERATION_ID}\n");
    assert_eq!(
        padded.parse::<FederationId>().expect("trimmed").to_string(),
        FEDERATION_ID
    );

    let padded = format!("  {ZEROS}\n");
    assert_eq!(
        padded.parse::<OperationId>().expect("trimmed").to_string(),
        ZEROS
    );

    let padded = format!("  {GATEWAY_ID}\n");
    assert_eq!(
        padded.parse::<GatewayId>().expect("trimmed").to_string(),
        GATEWAY_ID
    );

    let padded = format!("  {ZEROS}\n");
    assert_eq!(padded.parse::<Txid>().expect("trimmed").to_string(), ZEROS);
}

#[test]
fn a_gateway_id_is_a_public_key_not_a_hex_blob() {
    // The uncompressed spelling names the same key, so it parses and
    // compares equal, but the canonical output is always compressed.
    let compressed = GATEWAY_ID.parse::<GatewayId>().expect("valid");
    let uncompressed = GATEWAY_ID_UNCOMPRESSED
        .parse::<GatewayId>()
        .expect("the uncompressed spelling of the same key");
    assert_eq!(compressed, uncompressed);
    assert_eq!(uncompressed.to_string(), GATEWAY_ID);
    // Right-looking hex that is not a key is not an id: `05` is not a
    // valid compressed-point prefix.
    assert!(
        "051111111111111111111111111111111111111111111111111111111111111111"
            .parse::<GatewayId>()
            .is_err(),
        "66 hex characters are not automatically a public key"
    );
}

#[test]
fn a_malformed_id_is_invalid_input() {
    for rejected in ["", "op", "fed-id", "zz", "0266e4598d1d3c415f572a8488830b"] {
        assert_eq!(
            rejected.parse::<FederationId>().expect_err("rejected").code,
            crate::ErrorCode::InvalidInput
        );
        assert_eq!(
            rejected.parse::<OperationId>().expect_err("rejected").code,
            crate::ErrorCode::InvalidInput
        );
        assert_eq!(
            rejected.parse::<GatewayId>().expect_err("rejected").code,
            crate::ErrorCode::InvalidInput
        );
        assert_eq!(
            rejected.parse::<Txid>().expect_err("rejected").code,
            crate::ErrorCode::InvalidInput
        );
    }
}

#[test]
fn an_operation_id_prints_the_full_form_that_parses_back() {
    // Upstream's `Debug` prints an abbreviated `aabbccdd_11223344` form
    // that its own `FromStr` does not accept; the SDK must print the full
    // 64 characters or a copied id would not come back.
    let id = ZEROS.parse::<OperationId>().expect("valid");
    let printed = id.to_string();
    assert_eq!(printed.len(), 64);
    assert!(!printed.contains('_'));
    assert_eq!(printed.parse::<OperationId>().expect("re-parses"), id);
}

#[test]
fn a_cursor_round_trips_through_display_and_from_str() {
    let federation = FEDERATION_ID
        .parse::<FederationId>()
        .expect("a valid federation id");
    let id = ZEROS.parse::<OperationId>().expect("a valid operation id");
    let cursor = Cursor::new(federation.clone(), 1_700_000_000_000, id.clone());

    let printed = cursor.to_string();
    let parsed = printed.parse::<Cursor>().expect("round-trips");

    assert_eq!(parsed, cursor);
    assert_eq!(parsed.federation(), &federation);
    assert_eq!(parsed.created_at(), 1_700_000_000_000);
    assert_eq!(parsed.id(), &id);
}

#[test]
fn a_cursor_renders_as_opaque_lowercase_hex() {
    let federation = FEDERATION_ID
        .parse::<FederationId>()
        .expect("a valid federation id");
    let id = ZEROS.parse::<OperationId>().expect("a valid operation id");
    let cursor = Cursor::new(federation, 0, id.clone());

    let printed = cursor.to_string();
    assert_eq!(printed.len(), 146);
    assert!(
        printed
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_ne!(printed, id.to_string());
}

#[test]
fn a_cursor_from_a_different_version_is_refused() {
    let federation = FEDERATION_ID
        .parse::<FederationId>()
        .expect("a valid federation id");
    let id = ZEROS.parse::<OperationId>().expect("a valid operation id");
    let cursor = Cursor::new(federation, 0, id);

    let mut printed = cursor.to_string();
    // Flip the version byte (the first hex pair) to one this SDK never writes.
    let flipped = !CURSOR_VERSION;
    printed.replace_range(0..2, &format!("{flipped:02x}"));

    assert_eq!(
        printed.parse::<Cursor>().expect_err("wrong version").code,
        crate::ErrorCode::InvalidInput
    );
}

#[test]
fn a_truncated_or_padded_cursor_is_refused() {
    let federation = FEDERATION_ID
        .parse::<FederationId>()
        .expect("a valid federation id");
    let id = ZEROS.parse::<OperationId>().expect("a valid operation id");
    let cursor = Cursor::new(federation, 0, id);
    let printed = cursor.to_string();

    let truncated = &printed[..printed.len() - 2];
    assert_eq!(
        truncated.parse::<Cursor>().expect_err("too short").code,
        crate::ErrorCode::InvalidInput
    );

    let padded = format!("{printed}aa");
    assert_eq!(
        padded.parse::<Cursor>().expect_err("too long").code,
        crate::ErrorCode::InvalidInput
    );
}

#[test]
fn text_that_is_not_hex_is_refused() {
    for rejected in ["", "zz", "not a cursor"] {
        assert_eq!(
            rejected.parse::<Cursor>().expect_err("rejected").code,
            crate::ErrorCode::InvalidInput
        );
    }
}
