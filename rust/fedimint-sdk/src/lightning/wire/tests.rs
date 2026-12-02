use super::*;
use crate::Amount;
use crate::operation::{CUSTOM_META_KEY, custom_meta, from_custom_meta};

const GATEWAY_ID: &str = "0218845781f631c48f1c9709e23092067d06837f30aa0cd0544ac887fe91ddd166";
const INVOICE: &str = "lnbcrt1u1pj48ugqdq2vdhkven9v5pp5g3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zqsp5242424242424242424242424242424242424242424242424242s9qrsgqcqzys2reg4wsryjt5w8z33ugydecgfmgyvtttwa7e0yzlm803z203j9hqspa4lr6m09cd808xkw9uh4sxc8wf3w6k0gaf5zrqm7zhcxug0vqqpdkpja";

fn send_details() -> LnSendDetails {
    LnSendDetails {
        invoice: INVOICE.parse().expect("a valid regtest invoice"),
        invoice_amount: Amount::from_msats(100_000),
        fee: Amount::from_msats(1_050),
        total: Amount::from_msats(101_050),
        route: LightningRoute::Gateway {
            gateway_id: GATEWAY_ID.parse().expect("a valid gateway id"),
        },
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

fn receive_details() -> LnReceiveDetails {
    LnReceiveDetails {
        invoice: INVOICE.parse().expect("a valid regtest invoice"),
        description: "coffee".to_owned(),
        requested_amount: Amount::from_msats(100_000),
        invoice_amount: Amount::from_msats(100_000),
        fee: Amount::from_msats(500),
        net_credit: Amount::from_msats(99_500),
        gateway_id: Some(GATEWAY_ID.parse().expect("a valid gateway id")),
        expires_at: Timestamp::from_epoch_millis(1_700_003_600_000),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

#[test]
fn send_details_round_trip_through_json() {
    let details = send_details();
    let json = serde_json::to_string(&LnSendDetailsWire::from(&details)).expect("encode");
    assert_eq!(decode_send_details(&json).expect("decode"), details);
}

#[test]
fn the_send_wire_round_trips_with_and_without_the_gateway_fee() {
    let mut wire = LnSendDetailsWire::from(&send_details());
    wire.gateway_fee_msats = Some(50);
    let json = serde_json::to_string(&wire).expect("encode");
    assert!(json.contains("gateway_fee_msats"), "{json}");
    let decoded: LnSendDetailsWire = serde_json::from_str(&json).expect("decode");
    assert_eq!(decoded, wire);

    wire.gateway_fee_msats = None;
    let json = serde_json::to_string(&wire).expect("encode");
    assert!(!json.contains("gateway_fee_msats"), "{json}");
    let decoded: LnSendDetailsWire = serde_json::from_str(&json).expect("decode");
    assert_eq!(decoded, wire);
}

#[test]
fn a_send_record_without_the_gateway_fee_field_decodes() {
    // An older build's record, written before this field existed: the key is absent
    // entirely, not just `null`.
    let mut value = serde_json::to_value(LnSendDetailsWire::from(&send_details())).expect("encode");
    value
        .as_object_mut()
        .expect("an object")
        .remove("gateway_fee_msats");
    let wire: LnSendDetailsWire = serde_json::from_value(value).expect("decode");
    assert_eq!(wire.gateway_fee_msats, None);
    assert_eq!(
        LnSendDetails::try_from(wire).expect("decode"),
        send_details()
    );
}

#[test]
fn an_internal_route_round_trips() {
    let details = LnSendDetails {
        route: LightningRoute::Internal,
        ..send_details()
    };
    let json = serde_json::to_string(&LnSendDetailsWire::from(&details)).expect("encode");
    assert!(json.contains(r#""kind":"internal""#), "{json}");
    assert_eq!(decode_send_details(&json).expect("decode"), details);
}

#[test]
fn receive_details_round_trip_through_json() {
    let details = receive_details();
    let json = serde_json::to_string(&LnReceiveDetailsWire::from(&details)).expect("encode");
    assert!(!json.contains("reclaim_operation_id"), "{json}");
    assert_eq!(decode_receive_details(&json).expect("decode"), details);
}

#[test]
fn a_receive_without_a_gateway_round_trips() {
    let details = LnReceiveDetails {
        gateway_id: None,
        ..receive_details()
    };
    let json = serde_json::to_string(&LnReceiveDetailsWire::from(&details)).expect("encode");
    assert_eq!(decode_receive_details(&json).expect("decode"), details);
}

#[test]
fn the_reclaim_id_is_kept_on_the_wire_record_only() {
    let mut wire = LnReceiveDetailsWire::from(&receive_details());
    wire.reclaim_operation_id = Some("ab".repeat(32));
    let json = encode_receive_wire(&wire).expect("encode");
    assert_eq!(
        decode_receive_wire(&json)
            .expect("decode")
            .reclaim_operation_id
            .as_deref(),
        Some("ab".repeat(32).as_str())
    );
    // The public record does not expose it.
    assert_eq!(
        decode_receive_details(&json).expect("decode"),
        receive_details()
    );
}

#[test]
fn custom_meta_round_trips_through_from_custom_meta() {
    let wire = LnSendDetailsWire::from(&send_details());
    let meta = custom_meta(&wire).expect("encode");
    assert_eq!(from_custom_meta::<LnSendDetailsWire>(&meta), Some(wire));
}

#[test]
fn from_custom_meta_is_none_when_absent_or_malformed() {
    assert_eq!(
        from_custom_meta::<LnSendDetailsWire>(&serde_json::Value::Null),
        None
    );
    assert_eq!(
        from_custom_meta::<LnSendDetailsWire>(&serde_json::json!({"other": 1})),
        None
    );
    assert_eq!(
        from_custom_meta::<LnSendDetailsWire>(
            &serde_json::json!({ CUSTOM_META_KEY: "not the right shape" })
        ),
        None
    );
}

#[test]
fn every_final_send_state_round_trips() {
    let preimage: Preimage = "11".repeat(32).parse().expect("a preimage");
    for state in [
        LnSendState::Success {
            preimage,
            fee: Amount::from_msats(1_050),
            route: LightningRoute::Internal,
        },
        LnSendState::Refunded,
        LnSendState::Failed {
            reason: "gone".to_owned(),
        },
    ] {
        let encoded = encode_send_state(&state).expect("encode");
        assert_eq!(decode_send_state(&encoded).expect("decode"), state);
    }
}

#[test]
fn every_final_receive_state_round_trips() {
    for state in [
        LnReceiveState::Claimed,
        LnReceiveState::Canceled {
            reason: "withdrawn".to_owned(),
        },
        LnReceiveState::Expired,
        LnReceiveState::Failed,
    ] {
        let encoded = encode_receive_state(&state).expect("encode");
        assert_eq!(decode_receive_state(&encoded).expect("decode"), state);
    }
}

#[test]
fn a_malformed_record_is_an_internal_error() {
    for json in ["", "{}", r#"{"invoice":"nope"}"#] {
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
}
