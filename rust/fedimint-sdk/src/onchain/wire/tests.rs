use super::*;

/// A real regtest address, taken from `bitcoin`'s own test suite, matching the one
/// `src/onchain.rs`'s own tests use.
fn an_address() -> Address {
    "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl"
        .parse()
        .expect("a valid regtest address")
}

/// The all-zero txid, matching the one `src/onchain.rs`'s own tests use.
fn a_txid() -> Txid {
    "0000000000000000000000000000000000000000000000000000000000000000"
        .parse()
        .expect("a well-formed transaction id")
}

fn send_details() -> OnchainSendDetails {
    OnchainSendDetails {
        address: an_address(),
        amount: Sats::from_sats(25_000),
        fee: Amount::from_msats(1_234),
        total: Amount::from_msats(25_001_234),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

fn found_receive_details() -> OnchainReceiveDetails {
    OnchainReceiveDetails {
        address: an_address(),
        txid: a_txid(),
        gross_deposited: Sats::from_sats(100_000),
        fee: None,
        fee_breakdown: None,
        net_credit: None,
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

fn claimed_receive_details() -> OnchainReceiveDetails {
    OnchainReceiveDetails {
        fee: Some(Amount::from_msats(1_500)),
        fee_breakdown: Some(OnchainReceiveFeeBreakdown {
            peg_in: Amount::from_msats(1_000),
            network_claim: Amount::from_msats(200),
            primary_module: Amount::from_msats(200),
            dust: Amount::from_msats(100),
        }),
        net_credit: Some(Amount::from_msats(99_998_500)),
        ..found_receive_details()
    }
}

#[test]
fn send_details_round_trip_through_json() {
    let details = send_details();
    let json = serde_json::to_string(&OnchainSendDetailsWire::from(&details)).expect("encode");
    assert_eq!(decode_send_details(&json).expect("decode"), details);
}

#[test]
fn receive_details_round_trip_through_json_before_the_claim_settles() {
    let details = found_receive_details();
    let json = serde_json::to_string(&OnchainReceiveDetailsWire::from(&details)).expect("encode");
    assert_eq!(decode_receive_details(&json).expect("decode"), details);
}

#[test]
fn receive_details_round_trip_through_json_once_claimed() {
    let details = claimed_receive_details();
    let breakdown = details.fee_breakdown.clone().expect("set above");
    let summed = breakdown
        .peg_in
        .checked_add(breakdown.network_claim)
        .and_then(|partial| partial.checked_add(breakdown.primary_module))
        .and_then(|partial| partial.checked_add(breakdown.dust))
        .expect("no overflow at this magnitude");
    assert_eq!(summed, details.fee.expect("set above"));

    let json = serde_json::to_string(&OnchainReceiveDetailsWire::from(&details)).expect("encode");
    assert_eq!(decode_receive_details(&json).expect("decode"), details);
}

#[test]
fn the_private_walletv2_fields_stay_off_the_public_record() {
    let details = found_receive_details();
    let mut wire = OnchainReceiveDetailsWire::from(&details);
    let json = encode_receive_wire(&wire).expect("encode");
    assert!(!json.contains("upstream_operation_id"), "{json}");
    assert!(!json.contains("event_cursor"), "{json}");
    assert!(!json.contains("vout"), "{json}");
    assert_eq!(decode_receive_details(&json).expect("decode"), details);

    wire.upstream_operation_id = Some("ab".repeat(32));
    wire.event_cursor = Some(42);
    wire.vout = Some(1);
    let json = encode_receive_wire(&wire).expect("encode");
    assert!(json.contains("upstream_operation_id"), "{json}");
    assert!(json.contains("event_cursor"), "{json}");
    assert!(json.contains("vout"), "{json}");
    let decoded = decode_receive_wire(&json).expect("decode");
    assert_eq!(decoded.upstream_operation_id, wire.upstream_operation_id);
    assert_eq!(decoded.event_cursor, wire.event_cursor);
    assert_eq!(decoded.vout, wire.vout);
    // The public record still does not expose them.
    assert_eq!(decode_receive_details(&json).expect("decode"), details);
}

#[test]
fn every_final_send_state_round_trips() {
    for state in [
        OnchainSendState::Succeeded { txid: a_txid() },
        OnchainSendState::Refunded {
            reason: "the federation rejected the funding transaction".to_owned(),
        },
        OnchainSendState::Failed {
            reason: "the funding was accepted but no transaction came of it".to_owned(),
        },
    ] {
        let encoded = encode_send_state(&state).expect("encode");
        assert_eq!(decode_send_state(&encoded).expect("decode"), state);
    }
}

#[test]
fn every_final_receive_state_round_trips() {
    for state in [
        // A sub-satoshi net credit: `to_sats_exact` on it is `None`.
        OnchainReceiveState::Claimed {
            txid: a_txid(),
            gross_deposited: Sats::from_sats(100_000),
            net_credit: Amount::from_msats(99_998_500),
        },
        OnchainReceiveState::Failed {
            reason: "the claim was accepted but its notes could not be issued".to_owned(),
        },
    ] {
        let encoded = encode_receive_state(&state).expect("encode");
        assert_eq!(decode_receive_state(&encoded).expect("decode"), state);
    }
}

#[test]
fn a_malformed_record_is_an_internal_error() {
    for json in ["", "{}", r#"{"address":"nope"}"#] {
        assert_eq!(
            decode_send_details(json).expect_err("refused").code,
            ErrorCode::Internal
        );
        assert_eq!(
            decode_receive_details(json).expect_err("refused").code,
            ErrorCode::Internal
        );
    }
    assert_eq!(
        decode_send_state("nonsense").expect_err("refused").code,
        ErrorCode::Internal
    );
    assert_eq!(
        decode_receive_state("nonsense").expect_err("refused").code,
        ErrorCode::Internal
    );
}

#[test]
fn an_invalid_stored_address_is_an_internal_error() {
    let mut value =
        serde_json::to_value(OnchainSendDetailsWire::from(&send_details())).expect("encode");
    value.as_object_mut().expect("an object").insert(
        "address".to_owned(),
        serde_json::json!("not a bitcoin address"),
    );
    let json = serde_json::to_string(&value).expect("encode");
    assert_eq!(
        decode_send_details(&json).expect_err("refused").code,
        ErrorCode::Internal
    );

    let mut value = serde_json::to_value(OnchainReceiveDetailsWire::from(&found_receive_details()))
        .expect("encode");
    value.as_object_mut().expect("an object").insert(
        "address".to_owned(),
        serde_json::json!("not a bitcoin address"),
    );
    let json = serde_json::to_string(&value).expect("encode");
    assert_eq!(
        decode_receive_details(&json).expect_err("refused").code,
        ErrorCode::Internal
    );
}
