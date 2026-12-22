use fedimint_client_module::error::{ClientModuleError, InsufficientBalanceError};
use fedimint_core::module::Amounts;

use super::*;
use crate::DetailedOperationState;

/// The all-zero txid, which is not a real one; these tests never look at
/// its value, only carry it through a payload.
fn a_txid() -> Txid {
    "0000000000000000000000000000000000000000000000000000000000000000"
        .parse()
        .expect("a well-formed transaction id")
}

/// A real regtest address, taken from `bitcoin`'s own test suite: the
/// parse validates a checksum, so a plausible-looking string no longer
/// works here.
fn an_address() -> Address {
    "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl"
        .parse()
        .expect("a valid regtest address")
}

/// Generic over the pattern rather than over one kind, exactly as
/// `operation.rs` does for its probe pair: this compiles only if the
/// state type names its record and the record satisfies every bound
/// [`crate::OperationDetails`] imposes.
fn round_trip_details<S: DetailedOperationState>(details: S::Details) -> S::Details {
    details
}

#[test]
fn onchain_send_state_created_is_not_final() {
    assert!(!OnchainSendState::Created.is_final());
}

#[test]
fn onchain_send_state_succeeded_is_final() {
    assert!(OnchainSendState::Succeeded { txid: a_txid() }.is_final());
}

#[test]
fn onchain_send_state_refunded_is_final() {
    assert!(
        OnchainSendState::Refunded {
            reason: String::new(),
        }
        .is_final()
    );
}

#[test]
fn onchain_send_state_failed_is_final() {
    assert!(
        OnchainSendState::Failed {
            reason: String::new(),
        }
        .is_final()
    );
}

#[test]
fn onchain_receive_state_confirmed_is_not_final() {
    assert!(
        !OnchainReceiveState::Confirmed {
            txid: a_txid(),
            gross_deposited: Sats::from_sats(100_000),
        }
        .is_final()
    );
}

#[test]
fn onchain_receive_state_claimed_is_final() {
    assert!(
        OnchainReceiveState::Claimed {
            txid: a_txid(),
            gross_deposited: Sats::from_sats(100_000),
            net_credit: Amount::from_msats(99_998_500),
        }
        .is_final()
    );
}

#[test]
fn onchain_receive_state_failed_is_final() {
    assert!(
        OnchainReceiveState::Failed {
            reason: String::new(),
        }
        .is_final()
    );
}

/// `Claimed` is self-contained: a caller holding only this state can
/// name the transaction, the gross and the credit, with no earlier state.
#[test]
fn claimed_is_self_contained() {
    let state = OnchainReceiveState::Claimed {
        txid: a_txid(),
        gross_deposited: Sats::from_sats(100_000),
        net_credit: Amount::from_msats(99_998_500),
    };
    match state {
        OnchainReceiveState::Claimed {
            txid,
            gross_deposited,
            net_credit,
        } => {
            assert_eq!(txid, a_txid());
            assert_eq!(gross_deposited, Sats::from_sats(100_000));
            // A fee of 1500 msat leaves a credit that is not a whole
            // number of satoshis, which is why this field is an
            // `Amount`: as `Sats` it could only have been wrong.
            assert_eq!(net_credit, Amount::from_msats(99_998_500));
            assert_eq!(net_credit.to_sats_exact(), None);
        }
        _ => unreachable!("constructed as Claimed"),
    }
}

#[test]
fn send_details_total_is_the_amount_plus_the_exact_fee() {
    let amount = Sats::from_sats(25_000);
    let fee = Amount::from_msats(1_234_567);
    let details = OnchainSendDetails {
        address: an_address(),
        amount,
        fee,
        total: amount
            .to_amount()
            .expect("25 000 sat is representable in msat")
            .checked_add(fee)
            .expect("no overflow at this magnitude"),
        created_at: Timestamp::from_epoch_millis(1),
    };
    assert_eq!(details.total, Amount::from_msats(26_234_567));
    // The reason the fee and the total are `Amount`s: neither is a whole
    // number of satoshis, so a satoshi-typed accessor would have had to
    // round the debit down.
    assert_eq!(details.fee.to_sats_exact(), None);
    assert_eq!(details.total.to_sats_exact(), None);
    // ... while what reaches the destination genuinely is whole sats.
    assert_eq!(details.amount, Sats::from_sats(25_000));
}

#[test]
fn receive_details_fill_in_once_and_agree_with_claimed() {
    let gross = Sats::from_sats(100_000);
    let fee = Amount::from_msats(1_500);
    let net = gross
        .to_amount()
        .expect("100 000 sat is representable in msat")
        .checked_sub(fee)
        .expect("the fee is smaller than the deposit");

    let found = OnchainReceiveDetails {
        address: an_address(),
        txid: a_txid(),
        gross_deposited: gross,
        fee: None,
        fee_breakdown: None,
        net_credit: None,
        created_at: Timestamp::from_epoch_millis(1),
    };
    // What the claim costs is not known before it settles, and that is
    // not a failure to record anything.
    assert_eq!(found.fee, None);
    assert_eq!(found.net_credit, None);

    let claimed = OnchainReceiveDetails {
        fee: Some(fee),
        fee_breakdown: Some(OnchainReceiveFeeBreakdown {
            peg_in: fee,
            network_claim: Amount::from_msats(0),
            primary_module: Amount::from_msats(0),
            dust: Amount::from_msats(0),
        }),
        net_credit: Some(net),
        ..found.clone()
    };
    // The fields that were already fixed are untouched by the fill-in.
    assert_eq!(claimed.address, found.address);
    assert_eq!(claimed.txid, found.txid);
    assert_eq!(claimed.gross_deposited, found.gross_deposited);
    assert_eq!(claimed.created_at, found.created_at);
    assert_ne!(claimed, found);

    // The record and the final state report the same money.
    let state = OnchainReceiveState::Claimed {
        txid: a_txid(),
        gross_deposited: gross,
        net_credit: net,
    };
    match state {
        OnchainReceiveState::Claimed {
            txid,
            gross_deposited,
            net_credit,
        } => {
            assert_eq!(claimed.txid, txid);
            assert_eq!(claimed.gross_deposited, gross_deposited);
            assert_eq!(claimed.net_credit, Some(net_credit));
        }
        _ => unreachable!("constructed as Claimed"),
    }
}

#[test]
fn both_state_types_name_their_details_record() {
    let send = OnchainSendDetails {
        address: an_address(),
        amount: Sats::from_sats(1),
        fee: Amount::from_msats(1),
        total: Amount::from_msats(1_001),
        created_at: Timestamp::from_epoch_millis(0),
    };
    let receive = OnchainReceiveDetails {
        address: an_address(),
        txid: a_txid(),
        gross_deposited: Sats::from_sats(1),
        fee: None,
        fee_breakdown: None,
        net_credit: None,
        created_at: Timestamp::from_epoch_millis(0),
    };
    assert_eq!(round_trip_details::<OnchainSendState>(send.clone()), send);
    assert_eq!(
        round_trip_details::<OnchainReceiveState>(receive.clone()),
        receive
    );
}

#[test]
fn fee_breakdown_components_sum_to_the_aggregate() {
    let breakdown = OnchainSendFeeBreakdown {
        wallet_output: Amount::from_msats(1_200_000),
        funding: Amount::from_msats(34_000),
        change: Amount::from_msats(567),
    };
    let summed = breakdown
        .wallet_output
        .checked_add(breakdown.funding)
        .and_then(|partial| partial.checked_add(breakdown.change))
        .expect("no overflow at this magnitude");
    assert_eq!(summed, Amount::from_msats(1_234_567));
    // And the aggregate is why it is an `Amount`: the parts do not add
    // up to a whole number of satoshis.
    assert_eq!(summed.to_sats_exact(), None);
}

#[test]
fn check_network_accepts_a_regtest_address_on_regtest() {
    assert!(check_network(&an_address(), Network::Regtest).is_ok());
}

#[test]
fn check_network_refuses_it_on_mainnet_with_details() {
    let err = check_network(&an_address(), Network::Bitcoin).expect_err("wrong network");
    assert_eq!(err.code, ErrorCode::NetworkMismatch);
    match err.detail() {
        Some(ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        }) => {
            assert_eq!(*expected, Network::Bitcoin);
            assert_eq!(compatible, &vec![Network::Regtest]);
            assert_eq!(observed_prefix, "bcrt");
        }
        other => panic!("expected NetworkMismatch details, got {other:?}"),
    }
}

#[test]
fn check_amount_refuses_zero_and_below_dust() {
    let dust = bitcoin::Amount::from_sat(546);
    assert_eq!(
        check_amount(Sats::from_sats(0), dust)
            .expect_err("zero")
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        check_amount(Sats::from_sats(545), dust)
            .expect_err("below dust")
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn check_amount_accepts_at_dust() {
    assert!(check_amount(Sats::from_sats(546), bitcoin::Amount::from_sat(546)).is_ok());
}

/// The hand-built quote the withdrawal fee breakdown decision spells out: `input` 34 000
/// msat funds the transaction, `output` is the module's own 1 000 000 msat fee plus 567
/// msat of change, `dust` is 5 msat.
fn a_fee_quote() -> FeeQuote {
    FeeQuote {
        input: Amounts::new_bitcoin_msats(34_000),
        output: Amounts::new_bitcoin_msats(1_000_567),
        dust: Amounts::new_bitcoin_msats(5),
    }
}

#[test]
fn plan_of_builds_the_withdrawal_fee_breakdown() {
    let quote = a_fee_quote();
    let amount = Sats::from_sats(500_000);
    let plan = plan_of(
        Amount::from_msats(200_000),
        Amount::from_msats(1_000_000),
        &quote,
        amount,
        Terms::V2 {
            chain_fee: bitcoin::Amount::from_sat(200),
            quote: quote.clone(),
        },
    )
    .expect("a plan");
    assert_eq!(
        plan.breakdown,
        OnchainSendFeeBreakdown {
            wallet_output: Amount::from_msats(1_200_000),
            funding: Amount::from_msats(34_000),
            change: Amount::from_msats(572),
        }
    );
    assert_eq!(plan.fee, Amount::from_msats(1_234_572));
    assert_eq!(
        plan.total,
        amount
            .to_amount()
            .expect("500 000 sat is representable in msat")
            .checked_add(plan.fee)
            .expect("no overflow at this magnitude")
    );
}

#[test]
fn plan_of_with_output_below_the_module_fee_is_internal() {
    let quote = FeeQuote {
        input: Amounts::ZERO,
        output: Amounts::new_bitcoin_msats(10),
        dust: Amounts::ZERO,
    };
    let err = plan_of(
        Amount::from_msats(0),
        Amount::from_msats(25),
        &quote,
        Sats::from_sats(1),
        Terms::V2 {
            chain_fee: bitcoin::Amount::ZERO,
            quote: quote.clone(),
        },
    )
    .expect_err("inconsistent");
    assert_eq!(err.code, ErrorCode::Internal);
}

fn a_quote(expires_at: u64) -> OnchainQuoteInner {
    let quote = a_fee_quote();
    OnchainQuoteInner {
        federation_id: fedimint_core::config::FederationId::dummy(),
        address: an_address(),
        amount: Sats::from_sats(500_000),
        plan: plan_of(
            Amount::from_msats(200_000),
            Amount::from_msats(1_000_000),
            &quote,
            Sats::from_sats(500_000),
            Terms::V2 {
                chain_fee: bitcoin::Amount::from_sat(200),
                quote: quote.clone(),
            },
        )
        .expect("a plan"),
        expires_at: Timestamp::from_epoch_millis(expires_at),
    }
}

#[test]
fn a_quote_is_executable_until_it_expires_and_only_on_its_federation() {
    let quote = a_quote(1_000);
    let id = fedimint_core::config::FederationId::dummy();
    assert!(ensure_executable(&quote, id, 999).is_ok());
    assert!(ensure_executable(&quote, id, 1_000).is_ok());
    let err = ensure_executable(&quote, id, 1_001).expect_err("expired");
    assert_eq!(err.code, ErrorCode::QuoteExpired);
    match err.detail() {
        Some(ErrorDetails::QuoteExpired {
            expires_at,
            already_executed,
        }) => {
            assert_eq!(*expires_at, Timestamp::from_epoch_millis(1_000));
            assert!(!already_executed);
        }
        other => panic!("expected QuoteExpired details, got {other:?}"),
    }
    let other = fedimint_core::config::FederationId(fedimint_core::bitcoin::hashes::Hash::hash(
        b"another federation",
    ));
    assert_eq!(
        ensure_executable(&quote, other, 0)
            .expect_err("wrong federation")
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn quote_accessors_read_the_frozen_plan() {
    let quote = OnchainQuote::new(a_quote(5));
    assert_eq!(quote.amount(), Sats::from_sats(500_000));
    assert_eq!(quote.fee(), Amount::from_msats(1_234_572));
    assert_eq!(quote.total(), Amount::from_msats(501_234_572));
    assert_eq!(quote.expires_at(), Timestamp::from_epoch_millis(5));
    assert_eq!(
        quote.fee_breakdown().wallet_output,
        Amount::from_msats(1_200_000)
    );
}

#[test]
fn the_error_helpers_carry_their_details() {
    match quote_changed(Amount::from_msats(10), Amount::from_msats(12)).detail() {
        Some(ErrorDetails::QuoteTermsChanged {
            quoted_total,
            current_total,
        }) => {
            assert_eq!(*quoted_total, Amount::from_msats(10));
            assert_eq!(*current_total, Amount::from_msats(12));
        }
        other => panic!("expected QuoteTermsChanged, got {other:?}"),
    }
    match insufficient(Amount::from_msats(10), Amount::from_msats(3)).detail() {
        Some(ErrorDetails::InsufficientBalance {
            required,
            available,
        }) => {
            assert_eq!(*required, Amount::from_msats(10));
            assert_eq!(*available, Amount::from_msats(3));
        }
        other => panic!("expected InsufficientBalance, got {other:?}"),
    }
    assert_eq!(
        quote_expired(Timestamp::from_epoch_millis(1), true).code,
        ErrorCode::QuoteExpired
    );
    assert_eq!(unreachable("down").code, ErrorCode::FederationUnreachable);
    assert_eq!(internal("oops").code, ErrorCode::Internal);
    assert_eq!(subscribe_error("closed").code, ErrorCode::Internal);
    assert_eq!(timeout().code, ErrorCode::Timeout);
}

#[test]
fn a_fee_quote_shortfall_reports_the_withdrawal_and_the_balance_not_the_mints_remainder() {
    // A v1 mint holding nine 131,072 msat notes, asked to fund a 1,000 sat withdrawal with a
    // 180 sat on-chain fee, sets five of the notes aside to consolidate before it looks for
    // funding. What it reports is what was left to fund and what the other four covered.
    let short = TransactionSubmitError::InsufficientFunds(InsufficientBalanceError {
        requested_amount: fedimint_core::Amount::from_msats(524_640),
        total_amount: fedimint_core::Amount::from_msats(524_288),
    });
    let required = Amount::from_msats(1_180_000);
    let balance = Amount::from_msats(1_179_648);

    let err = fee_quote_refusal(&short, required, Some(balance), "could not quote");
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    match err.detail() {
        Some(ErrorDetails::InsufficientBalance {
            required: reported,
            available,
        }) => {
            assert_eq!(*reported, required);
            assert_eq!(*available, balance);
        }
        other => panic!("expected InsufficientBalance, got {other:?}"),
    }

    // The balance could not be read, or it covers the amount and only the mint's own fee
    // tips it over: either way the pair would not show a shortfall, so none is reported.
    for available in [None, Some(required), Some(Amount::from_msats(1_180_100))] {
        let err = fee_quote_refusal(&short, required, available, "could not quote");
        assert_eq!(err.code, ErrorCode::InsufficientBalance);
        assert!(err.detail().is_none(), "{:?}", err.detail());
    }
}

#[test]
fn any_other_fee_quote_failure_keeps_its_whole_cause_chain() {
    // `TransactionSubmitError::PrimaryModule` prints only "The primary module failed" and
    // keeps the reason behind `source()`, so the message has to carry the chain.
    let unrelated =
        TransactionSubmitError::PrimaryModule(ClientModuleError::other("the federation timed out"));
    let err = fee_quote_refusal(
        &unrelated,
        Amount::from_msats(10),
        None,
        "could not quote the funding fee",
    );
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(
        err.message.starts_with("could not quote the funding fee: "),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("The primary module failed"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("the federation timed out"),
        "{}",
        err.message
    );
}

/// The hand-built claim the defect fix's own worked example uses: a 100 000 000 msat input,
/// a 1 000 000 msat peg-in fee, and three change notes the mint shaped to hit its target note
/// count, 67 108 864 / 31 000 000 / 890 000 msat, each charged the same 100 msat fee. Dust is
/// whatever the notes plus their fees left of the input after the peg-in fee: 99 000 000
/// available less 98 999 164 actually minted, 836 msat.
#[test]
fn figures_of_builds_the_claim_fee_breakdown_from_its_own_outputs() {
    let outputs = [
        (Amount::from_msats(67_108_864), Amount::from_msats(100)),
        (Amount::from_msats(31_000_000), Amount::from_msats(100)),
        (Amount::from_msats(890_000), Amount::from_msats(100)),
    ];
    let (fee, breakdown, net_credit) = figures_of(
        &outputs,
        &[],
        Amount::from_msats(100_000_000),
        Amount::from_msats(1_000_000),
        Amount::from_msats(0),
        Sats::from_sats(100_000),
    )
    .expect("a claim");
    assert_eq!(net_credit, Amount::from_msats(98_998_864));
    assert_eq!(
        breakdown,
        OnchainReceiveFeeBreakdown {
            peg_in: Amount::from_msats(1_000_000),
            network_claim: Amount::from_msats(0),
            primary_module: Amount::from_msats(300),
            dust: Amount::from_msats(836),
        }
    );
    assert_eq!(fee, Amount::from_msats(1_001_136));
}

#[test]
fn figures_of_refuses_a_claim_that_minted_more_than_its_input_allows() {
    let outputs = [(Amount::from_msats(200_000_000), Amount::from_msats(0))];
    let err = figures_of(
        &outputs,
        &[],
        Amount::from_msats(0),
        Amount::from_msats(0),
        Amount::from_msats(0),
        Sats::from_sats(100_000),
    )
    .expect_err("the notes minted exceed the input amount");
    assert_eq!(err.code, ErrorCode::Internal);
}

/// A consolidating claim on a funded wallet: one 10 000 msat output (fee 10) minted beside
/// two mint inputs it melted, 3 000 and 2 000 msat (fee 5 each), on top of an 8 000 msat
/// wallet input charged a 100 msat peg-in fee. `net_credit` is the output net of what was
/// melted back (10 000 − 5 000 = 5 000), `primary_module` every mint fee paid regardless of
/// direction (10 + 5 + 5 = 20), and `dust` what the wallet input's net amount plus the melted
/// notes leaves once the output and its fee, and the melted notes' own fees, are paid:
/// (8 000 − 100) + 5 000 − (10 000 + 10) − 10 = 2 880 msat.
#[test]
fn figures_of_reads_the_net_movement_of_a_claim_with_mint_inputs() {
    let outputs = [(Amount::from_msats(10_000), Amount::from_msats(10))];
    let mint_inputs = [
        (Amount::from_msats(3_000), Amount::from_msats(5)),
        (Amount::from_msats(2_000), Amount::from_msats(5)),
    ];
    let (fee, breakdown, net_credit) = figures_of(
        &outputs,
        &mint_inputs,
        Amount::from_msats(8_000),
        Amount::from_msats(100),
        Amount::from_msats(0),
        Sats::from_sats(8),
    )
    .expect("a consolidating claim");
    assert_eq!(net_credit, Amount::from_msats(5_000));
    assert_eq!(
        breakdown,
        OnchainReceiveFeeBreakdown {
            peg_in: Amount::from_msats(100),
            network_claim: Amount::from_msats(0),
            primary_module: Amount::from_msats(20),
            dust: Amount::from_msats(2_880),
        }
    );
    assert_eq!(fee, Amount::from_msats(3_000));
}

/// A claim transaction with no outputs would otherwise be read as a zero credit with the
/// whole deposit folded into dust; `check_claim_shape` refuses it before any output is read.
#[test]
fn check_claim_shape_refuses_a_claim_with_no_outputs() {
    let err = check_claim_shape(1, 1, 0).expect_err("a claim with no outputs");
    assert_eq!(err.code, ErrorCode::Internal);
}

/// A funded wallet's claim consolidating notes: one wallet input plus mint inputs beside it
/// is a valid shape, not just the single-input case.
#[test]
fn check_claim_shape_accepts_one_wallet_input_plus_mint_inputs() {
    check_claim_shape(1, 3, 1).expect("one wallet input plus two mint inputs");
}

#[test]
fn check_claim_shape_refuses_a_claim_with_no_wallet_input() {
    let err = check_claim_shape(0, 2, 1).expect_err("a claim with no wallet input");
    assert_eq!(err.code, ErrorCode::Internal);
}

#[test]
fn check_claim_shape_refuses_a_claim_with_two_wallet_inputs() {
    let err = check_claim_shape(2, 2, 1).expect_err("a claim with two wallet inputs");
    assert_eq!(err.code, ErrorCode::Internal);
}
