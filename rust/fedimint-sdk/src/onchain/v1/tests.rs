use fedimint_client_module::error::{
    ClientModuleError, InsufficientBalanceError, OperationAlreadyExistsError,
};
use fedimint_core::bitcoin;

use super::*;
use crate::Timestamp;

#[test]
fn a_withdrawal_shortfall_reports_the_quoted_total_and_the_balance() {
    // What the mint reports after setting notes aside to consolidate: what was left to
    // fund and what the remaining notes covered, neither of them the withdrawal or the
    // balance.
    let short = TransactionSubmitError::InsufficientFunds(InsufficientBalanceError {
        requested_amount: fedimint_core::Amount::from_msats(524_640),
        total_amount: fedimint_core::Amount::from_msats(524_288),
    });
    let total = Amount::from_msats(1_180_000);
    let balance = Amount::from_msats(1_179_648);

    let err = map_withdraw_error(&short, total, Some(balance));
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    match err.detail() {
        Some(crate::ErrorDetails::InsufficientBalance {
            required,
            available,
        }) => {
            assert_eq!(*required, total);
            assert_eq!(*available, balance);
        }
        other => panic!("expected InsufficientBalance, got {other:?}"),
    }

    // A balance that could not be read leaves the refusal without figures.
    let err = map_withdraw_error(&short, total, None);
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    assert!(err.detail().is_none(), "{:?}", err.detail());
}

#[test]
fn any_other_withdrawal_failure_keeps_its_whole_cause_chain() {
    let unrelated =
        TransactionSubmitError::PrimaryModule(ClientModuleError::other("the notes are locked"));
    let err = map_withdraw_error(&unrelated, Amount::from_msats(10), None);
    assert_eq!(err.code, ErrorCode::Internal);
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

#[test]
fn an_unverified_federation_cannot_hand_out_a_deposit_address() {
    let err = map_deposit_address_error(&DepositAddressError::SafeDepositUnverified);
    assert_eq!(err.code, ErrorCode::NotSupported);
    let other = map_deposit_address_error(&DepositAddressError::OperationAlreadyExists(
        OperationAlreadyExistsError {
            operation_id: OperationId::new_random(),
        },
    ));
    assert_eq!(other.code, ErrorCode::Internal);
}

fn a_bitcoin_txid() -> bitcoin::Txid {
    "0000000000000000000000000000000000000000000000000000000000000000"
        .parse()
        .expect("a well-formed transaction id")
}

fn an_address() -> String {
    "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl".to_owned()
}

fn an_operation_id() -> OperationId {
    OperationId::new_random()
}

#[test]
fn withdraw_states_fold_onto_the_send_lifecycle() {
    let txid = a_bitcoin_txid();
    let cases = [
        (
            WithdrawState::Created,
            SendStep::State(OnchainSendState::Created),
        ),
        (
            WithdrawState::Succeeded(txid),
            SendStep::State(OnchainSendState::Succeeded {
                txid: Txid::from_upstream(txid),
            }),
        ),
        // Not `Refunded`: a rejected funding is a step towards an ending, not one. Which
        // ending it becomes is the settle gate's to say.
        (
            WithdrawState::Failed("the funding transaction was rejected".to_owned()),
            SendStep::FundingRejected {
                reason: "the funding transaction was rejected".to_owned(),
            },
        ),
    ];
    for (upstream, expected) in cases {
        assert_eq!(map_withdraw(&upstream), expected, "{upstream:?}");
    }
}

#[test]
fn deposit_states_fold_onto_the_progress_of_the_claim() {
    let out_point = bitcoin::OutPoint {
        txid: a_bitcoin_txid(),
        vout: 0,
    };
    let paid = bitcoin::Amount::from_sat(50_000);

    // Everything up to and including upstream's own `Confirmed` is a claim in progress: a
    // record exists only for a payment that is already being claimed.
    for claiming in [
        DepositStateV2::WaitingForTransaction,
        DepositStateV2::WaitingForConfirmation {
            btc_deposited: paid,
            btc_out_point: out_point,
        },
        DepositStateV2::Confirmed {
            btc_deposited: paid,
            btc_out_point: out_point,
        },
    ] {
        assert_eq!(progress_of(&claiming), Progress::Claiming, "{claiming:?}");
    }
    assert_eq!(
        progress_of(&DepositStateV2::Claimed {
            btc_deposited: paid,
            btc_out_point: out_point,
        }),
        Progress::Claimed
    );
    assert_eq!(
        progress_of(&DepositStateV2::Failed("boom".to_owned())),
        Progress::Failed("boom".to_owned())
    );
}

/// The entry the module writes when it hands an address out is not a deposit: it backfills
/// nothing, and it is recognised as the allocation reconciliation leaves alone.
#[test]
fn a_deposit_address_log_entry_backfills_nothing() {
    let meta = serde_json::json!({
        "variant": {
            "deposit": {
                "address": an_address(),
            },
        },
        "extra_meta": {},
    });
    assert!(backfill(an_operation_id(), &meta, 1_700_000_000_000).is_none());
    assert!(is_address_allocation(&meta));
}

#[test]
fn a_withdraw_log_entry_is_not_an_address_allocation() {
    let meta = serde_json::json!({
        "variant": {
            "withdraw": {
                "address": an_address(),
                "amount": 25_000,
                "fee": { "fee_rate": { "sats_per_kvb": 10_000 }, "total_weight": 4_000 },
                "change": [],
            },
        },
        "extra_meta": {},
    });
    assert!(!is_address_allocation(&meta));
    assert!(!is_address_allocation(&serde_json::Value::Null));
}

#[test]
fn a_withdraw_log_entry_without_our_wire_backfills_an_estimate() {
    let meta = serde_json::json!({
        "variant": {
            "withdraw": {
                "address": an_address(),
                "amount": 25_000,
                "fee": { "fee_rate": { "sats_per_kvb": 10_000 }, "total_weight": 4_000 },
                "change": [],
            },
        },
        "extra_meta": {},
    });
    let backfilled = backfill(an_operation_id(), &meta, 1_700_000_000_000).expect("recognised");
    assert_eq!(backfilled.kind, kinds::ONCHAIN_SEND);
    let details = wire::decode_send_details(&backfilled.details).expect("decode");
    assert_eq!(details.amount, Sats::from_sats(25_000));
    assert_eq!(details.fee, Amount::from_msats(10_000_000));
    assert_eq!(details.total, Amount::from_msats(35_000_000));
}

#[test]
fn a_withdraw_log_entry_with_our_wire_backfills_exactly() {
    let exact = OnchainSendDetails {
        address: an_address().parse().expect("a valid address"),
        amount: Sats::from_sats(25_000),
        fee: Amount::from_msats(1_234),
        total: Amount::from_msats(25_001_234),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let our_wire = wire::OnchainSendDetailsWire::from(&exact);
    let meta = serde_json::json!({
        "variant": {
            "withdraw": {
                "address": an_address(),
                "amount": 25_000,
                "fee": { "fee_rate": { "sats_per_kvb": 10_000 }, "total_weight": 4_000 },
                "change": [],
            },
        },
        "extra_meta": custom_meta(&our_wire).expect("encode"),
    });
    // The upstream meta's own fee, if it were used, would imply a fee of 10 000 000 msat
    // rather than the wire's 1 234: this proves our own copy wins rather than the estimate.
    let backfilled = backfill(an_operation_id(), &meta, 999).expect("recognised");
    assert_eq!(backfilled.kind, kinds::ONCHAIN_SEND);
    let recovered = wire::decode_send_details(&backfilled.details).expect("decode");
    assert_eq!(recovered, exact);
}

#[test]
fn an_rbf_withdraw_log_entry_backfills_nothing() {
    let meta = serde_json::json!({
        "variant": {
            "rbf_withdraw": {
                "rbf": {
                    "fees": { "fee_rate": { "sats_per_kvb": 1_000 }, "total_weight": 400 },
                    "txid": "0".repeat(64),
                },
                "change": [],
            },
        },
        "extra_meta": {},
    });
    assert!(backfill(an_operation_id(), &meta, 0).is_none());
}

/// What the deposit code does with nothing but storage.
#[cfg(not(target_family = "wasm"))]
mod stored;
