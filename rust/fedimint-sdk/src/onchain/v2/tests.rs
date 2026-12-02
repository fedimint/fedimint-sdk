use fedimint_client_module::ClientModuleError;
use fedimint_core::BitcoinHash;
use fedimint_core::bitcoin::address::NetworkUnchecked;

use super::*;
use crate::{Amount, Timestamp};

#[test]
fn a_send_error_maps_to_the_code_that_names_its_cause() {
    assert_eq!(
        map_send_error(SendError::WrongNetwork).code,
        ErrorCode::NetworkMismatch
    );
    assert_eq!(
        map_send_error(SendError::DustValue).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_send_error(SendError::InsufficientFunds).code,
        ErrorCode::InsufficientBalance
    );
    assert_eq!(
        map_send_error(SendError::NoConsensusFeerateAvailable).code,
        ErrorCode::FederationUnreachable
    );
    assert_eq!(
        map_send_error(SendError::UnsupportedAddress).code,
        ErrorCode::InvalidInput
    );
    // A fee request that no guardian answered.
    let no_answer = fedimint_api_client::api::FederationError {
        method: "send_fee".to_owned(),
        params: serde_json::Value::Null,
        general: None,
        peer_errors: Default::default(),
    };
    assert_eq!(
        map_send_error(SendError::Federation(Box::new(no_answer))).code,
        ErrorCode::FederationUnreachable
    );
}

#[test]
fn a_failed_send_keeps_its_whole_cause_chain() {
    let failed = SendError::Failed(TransactionSubmitError::PrimaryModule(
        ClientModuleError::other("the notes are locked"),
    ));
    let err = map_send_error(failed);
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(
        err.message
            .contains("The send transaction could not be submitted"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("The primary module failed"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("the notes are locked"),
        "{}",
        err.message
    );
}

fn a_bitcoin_txid() -> bitcoin::Txid {
    "0000000000000000000000000000000000000000000000000000000000000000"
        .parse()
        .expect("a well-formed transaction id")
}

fn upstream_address() -> bitcoin::Address<NetworkUnchecked> {
    "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl"
        .parse()
        .expect("a valid regtest address")
}

fn an_address() -> Address {
    "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl"
        .parse()
        .expect("a valid regtest address")
}

fn an_operation_id() -> OperationId {
    OperationId::new_random()
}

fn a_change_range() -> fedimint_core::OutPointRange {
    fedimint_core::OutPointRange::new_single(fedimint_core::TransactionId::all_zeros(), 0)
        .expect("a range")
}

fn send_meta(value_sats: u64, fee_sats: u64, custom_meta: serde_json::Value) -> serde_json::Value {
    serde_json::to_value(WalletOperationMeta::Send(SendMeta {
        change_outpoint_range: a_change_range(),
        address: upstream_address(),
        value: bitcoin::Amount::from_sat(value_sats),
        fee: bitcoin::Amount::from_sat(fee_sats),
        custom_meta,
    }))
    .expect("serialises")
}

fn receive_meta(
    address: Option<bitcoin::Address<NetworkUnchecked>>,
    value_sats: u64,
    fee_sats: u64,
    outpoint: Option<bitcoin::OutPoint>,
) -> serde_json::Value {
    serde_json::to_value(WalletOperationMeta::Receive(ReceiveMeta {
        change_outpoint_range: a_change_range(),
        value: bitcoin::Amount::from_sat(value_sats),
        fee: bitcoin::Amount::from_sat(fee_sats),
        address,
        outpoint,
    }))
    .expect("serialises")
}

/// A deposit record's stored details, as [`backfill`] writes them for a claim of `outpoint`.
fn details_of_a_claim(outpoint: bitcoin::OutPoint) -> String {
    let meta = receive_meta(Some(upstream_address()), 100_000, 500, Some(outpoint));
    backfill(an_operation_id(), &meta, 1_700_000_000_000)
        .expect("recognised")
        .details
}

#[test]
fn a_claim_names_the_output_it_claims() {
    let outpoint = bitcoin::OutPoint {
        txid: a_bitcoin_txid(),
        vout: 3,
    };
    let meta = receive_meta(Some(upstream_address()), 100_000, 500, Some(outpoint));
    assert_eq!(paid_by(&meta), Some(Paid(outpoint)));

    // Only a claim that names both the address and the output is one of a deposit.
    assert!(paid_by(&receive_meta(None, 100_000, 500, Some(outpoint))).is_none());
    assert!(paid_by(&receive_meta(Some(upstream_address()), 100_000, 500, None)).is_none());
    assert!(paid_by(&send_meta(100_000, 500, serde_json::Value::Null)).is_none());
    assert!(paid_by(&serde_json::Value::Null).is_none());
}

#[test]
fn map_final_send_states_fold_onto_the_send_lifecycle() {
    let txid = a_bitcoin_txid();
    let cases = [
        (
            FinalSendOperationState::Success(txid),
            SendStep::State(OnchainSendState::Succeeded {
                txid: Txid::from_upstream(txid),
            }),
        ),
        // Not `Refunded`: a rejected funding is a step towards an ending, not one. Which
        // ending it becomes is the settle gate's to say.
        (
            FinalSendOperationState::Aborted,
            SendStep::FundingRejected {
                reason: "the federation rejected the funding transaction".to_owned(),
            },
        ),
        // `Failure` is not a funding rejection and has no recovery to wait for, so it stays
        // an ending of its own.
        (
            FinalSendOperationState::Failure,
            SendStep::State(OnchainSendState::Failed {
                reason: "the funding was accepted but no transaction came of it".to_owned(),
            }),
        ),
    ];
    for (upstream, expected) in cases {
        assert_eq!(map_final_send(&upstream), expected, "{upstream:?}");
    }
}

#[test]
fn a_send_log_entry_without_our_wire_backfills_an_estimate() {
    let meta = send_meta(25_000, 500, serde_json::Value::Null);
    let backfilled = backfill(an_operation_id(), &meta, 1_700_000_000_000).expect("recognised");
    assert_eq!(backfilled.kind, kinds::ONCHAIN_SEND);
    assert_eq!(backfilled.phase, None);
    assert_eq!(backfilled.final_state, None);
    let details = wire::decode_send_details(&backfilled.details).expect("decode");
    assert_eq!(details.amount, Sats::from_sats(25_000));
    assert_eq!(details.fee, Amount::from_msats(500_000));
    assert_eq!(details.total, Amount::from_msats(25_500_000));
}

#[test]
fn a_send_log_entry_with_our_wire_backfills_exactly() {
    let exact = OnchainSendDetails {
        address: an_address(),
        amount: Sats::from_sats(25_000),
        fee: Amount::from_msats(1_234),
        total: Amount::from_msats(25_001_234),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let our_wire = wire::OnchainSendDetailsWire::from(&exact);
    let meta = send_meta(25_000, 500, custom_meta(&our_wire).expect("encode"));
    // The upstream meta's own fee, if it were used, would imply a fee of 500 000 msat
    // rather than the wire's 1 234: this proves our own copy wins over the estimate.
    let backfilled = backfill(an_operation_id(), &meta, 999).expect("recognised");
    assert_eq!(backfilled.kind, kinds::ONCHAIN_SEND);
    let recovered = wire::decode_send_details(&backfilled.details).expect("decode");
    assert_eq!(recovered, exact);
}

#[test]
fn a_receive_log_entry_backfills_a_receive_record() {
    let txid = a_bitcoin_txid();
    let outpoint = bitcoin::OutPoint { txid, vout: 0 };
    let id = an_operation_id();
    let meta = receive_meta(Some(upstream_address()), 100_000, 500, Some(outpoint));
    let backfilled = backfill(id, &meta, 1_700_000_000_000).expect("recognised");
    assert_eq!(backfilled.kind, kinds::ONCHAIN_RECEIVE);
    assert_eq!(backfilled.phase, None);
    assert_eq!(backfilled.final_state, None);
    let raw = wire::decode_receive_wire(&backfilled.details).expect("decode");
    assert_eq!(
        raw.address,
        upstream_address().assume_checked_ref().to_string()
    );
    assert_eq!(raw.txid, Txid::from_upstream(txid).to_string());
    assert_eq!(raw.gross_deposited_sats, 100_000);
    // The claim the record follows is the entry's own, and the output is kept whole, which
    // is what tells a later claim of the same deposit from a claim of another.
    assert_eq!(raw.upstream_operation_id, Some(id.fmt_full().to_string()));
    assert_eq!(raw.vout, Some(0));
    assert_eq!(raw.created_at, 1_700_000_000_000);
}

#[test]
fn a_receive_log_entry_with_no_address_backfills_nothing() {
    let outpoint = bitcoin::OutPoint {
        txid: a_bitcoin_txid(),
        vout: 0,
    };
    let meta = receive_meta(None, 100_000, 500, Some(outpoint));
    assert!(backfill(an_operation_id(), &meta, 0).is_none());
}

#[test]
fn a_receive_log_entry_with_no_outpoint_backfills_nothing() {
    let meta = receive_meta(Some(upstream_address()), 100_000, 500, None);
    assert!(backfill(an_operation_id(), &meta, 0).is_none());
}

/// What the claim-following code does with nothing but storage: none of these needs a
/// client, and a federation rejecting a claim cannot be provoked from a test.
#[cfg(not(target_family = "wasm"))]
mod stored;
