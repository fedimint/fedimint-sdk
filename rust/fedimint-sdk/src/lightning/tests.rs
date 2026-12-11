use fedimint_client_module::ClientModuleError;
use fedimint_client_module::error::InsufficientBalanceError;

use super::*;
use crate::operation::DetailedOperationState;

/// A real compressed secp256k1 public key, from that crate's own test
/// suite. A gateway id is a public key, so the 30-character hex string this
/// fixture used before could never have been one.
const GATEWAY_ID: &str = "0218845781f631c48f1c9709e23092067d06837f30aa0cd0544ac887fe91ddd166";

/// A real regtest invoice for 100_000 msat, so the fixture's numbers and
/// its invoice agree. Built once from fixed inputs; the parse now checks a
/// bech32 checksum, so a placeholder string no longer works here.
const SEND_INVOICE: &str = "lnbcrt1u1pj48ugqdq2vdhkven9v5pp5g3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zqsp5242424242424242424242424242424242424242424242424242s9qrsgqcqzys2reg4wsryjt5w8z33ugydecgfmgyvtttwa7e0yzlm803z203j9hqspa4lr6m09cd808xkw9uh4sxc8wf3w6k0gaf5zrqm7zhcxug0vqqpdkpja";
/// A real regtest invoice for 50_000 msat with the description `"coffee"`.
const RECEIVE_INVOICE: &str = "lnbcrt500n1pj48ugqdq2vdhkven9v5pp5venxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenqsp5wamhwamhwamhwamhwamhwamhwamhwamhwamhwamhwamhwamhwams9qrsgqcqzys5kgh9l4h6e67k4ettmrxnlqvw233ym34zqj6fyhypm4ajk2uu635nnv56unxj48ptuy9p00ezgwjc47nvd7m5w38p5qey34eyulqatqpjh6ntz";

/// A send record with the numbers of one plausible payment: 100,000 msat
/// to the payee, 1,050 msat of aggregate fee, 101,050 msat debited.
fn send_details() -> LnSendDetails {
    LnSendDetails {
        invoice: SEND_INVOICE.parse().expect("a valid regtest invoice"),
        invoice_amount: Amount::from_msats(100_000),
        fee: Amount::from_msats(1_050),
        total: Amount::from_msats(101_050),
        route: LightningRoute::Gateway {
            gateway_id: GATEWAY_ID.parse().expect("a valid gateway id"),
        },
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

/// A receive record for an invoice of 50,000 msat with a 500 msat
/// receive-side fee: the payer is asked for exactly what was requested
/// and the fee comes out of it.
fn receive_details() -> LnReceiveDetails {
    LnReceiveDetails {
        invoice: RECEIVE_INVOICE.parse().expect("a valid regtest invoice"),
        description: "coffee".to_owned(),
        requested_amount: Amount::from_msats(50_000),
        invoice_amount: Amount::from_msats(50_000),
        fee: Amount::from_msats(500),
        net_credit: Amount::from_msats(49_500),
        gateway_id: Some(GATEWAY_ID.parse().expect("a valid gateway id")),
        expires_at: Timestamp::from_epoch_millis(1_700_003_600_000),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

/// Generic over the pattern, so this compiles only if each state type
/// names its record and the record satisfies every bound
/// `OperationDetails` imposes.
fn round_trip<S: DetailedOperationState>(details: S::Details) -> S::Details {
    details
}

#[test]
fn ln_send_state_names_its_details_record() {
    let details = send_details();
    assert_eq!(round_trip::<LnSendState>(details.clone()), details);
}

#[test]
fn ln_receive_state_names_its_details_record() {
    let details = receive_details();
    assert_eq!(round_trip::<LnReceiveState>(details.clone()), details);
}

#[test]
fn ln_send_details_total_is_the_amount_plus_the_aggregate_fee() {
    let details = send_details();
    assert_eq!(
        details.invoice_amount.checked_add(details.fee),
        Some(details.total),
    );
}

#[test]
fn ln_send_details_keep_the_fee_and_route_of_a_payment_that_was_refunded() {
    // A refunded send carries no fee and no route on its state; the record
    // is what keeps both readable.
    let details = send_details();
    let state = LnSendState::Refunded;
    assert!(state.is_final());
    assert_eq!(details.fee, Amount::from_msats(1_050));
    assert_eq!(
        details.route,
        LightningRoute::Gateway {
            gateway_id: GATEWAY_ID.parse().expect("a valid gateway id"),
        },
    );
}

#[test]
fn ln_send_details_and_success_agree_on_the_fee_and_route() {
    // Two copies of the same value from the same quote, never two
    // different numbers.
    let details = send_details();
    let state = LnSendState::Success {
        preimage: "0000000000000000000000000000000000000000000000000000000000000000"
            .parse()
            .expect("a well-formed preimage"),
        fee: details.fee,
        route: details.route.clone(),
    };
    match state {
        LnSendState::Success { fee, route, .. } => {
            assert_eq!(fee, details.fee);
            assert_eq!(route, details.route);
        }
        other => panic!("expected Success, got {other:?}"),
    }
}

#[test]
fn ln_send_details_can_record_an_internal_route() {
    // An internal payment has no gateway, and still has a fee.
    let details = LnSendDetails {
        route: LightningRoute::Internal,
        ..send_details()
    };
    assert_eq!(details.route, LightningRoute::Internal);
    assert_ne!(details.fee, Amount::from_msats(0));
}

#[test]
fn ln_receive_details_invoice_amount_is_the_net_credit_plus_the_fee() {
    let details = receive_details();
    assert_eq!(
        details.net_credit.checked_add(details.fee),
        Some(details.invoice_amount),
    );
}

#[test]
fn ln_receive_details_follow_the_deducted_fee_convention() {
    // The payer is asked for exactly what the application requested, and
    // the fee comes out of it.
    let details = receive_details();
    assert_eq!(details.invoice_amount, details.requested_amount);
    assert!(details.net_credit < details.invoice_amount);
}

#[test]
fn ln_receive_details_can_record_that_no_gateway_took_part() {
    let details = LnReceiveDetails {
        gateway_id: None,
        ..receive_details()
    };
    assert_eq!(details.gateway_id, None);
}

#[test]
fn ln_receive_details_keep_the_invoice_and_expiry_a_waiting_state_omits() {
    // The QR code and the countdown come from the record, not from the
    // state, which carries neither.
    let details = receive_details();
    assert!(!LnReceiveState::WaitingForPayment.is_final());
    assert_eq!(
        details.invoice,
        RECEIVE_INVOICE
            .parse::<Bolt11Invoice>()
            .expect("a valid regtest invoice"),
    );
    assert!(details.expires_at > details.created_at);
}

#[test]
fn ln_fee_breakdown_components_sum_to_the_aggregate() {
    let breakdown = LnFeeBreakdown {
        gateway: Amount::from_msats(1_000),
        lightning_module: Amount::from_msats(25),
        primary_module: Amount::from_msats(20),
        dust: Amount::from_msats(5),
    };
    let summed = [
        breakdown.gateway,
        breakdown.lightning_module,
        breakdown.primary_module,
        breakdown.dust,
    ]
    .into_iter()
    .try_fold(Amount::from_msats(0), Amount::checked_add);
    assert_eq!(summed, Some(send_details().fee));
}

#[test]
fn ln_fee_breakdown_charges_no_gateway_on_an_internal_route() {
    // No gateway means no gateway fee, not no fee.
    let breakdown = LnFeeBreakdown {
        gateway: Amount::from_msats(0),
        lightning_module: Amount::from_msats(25),
        primary_module: Amount::from_msats(20),
        dust: Amount::from_msats(5),
    };
    assert_eq!(breakdown.gateway, Amount::from_msats(0));
    assert_ne!(breakdown.primary_module, Amount::from_msats(0));
}

#[test]
fn ln_send_state_created_is_not_final() {
    assert!(!LnSendState::Created.is_final());
}

#[test]
fn ln_send_state_funded_is_not_final() {
    assert!(!LnSendState::Funded.is_final());
}

#[test]
fn ln_send_state_success_is_final() {
    assert!(
        LnSendState::Success {
            preimage: "0000000000000000000000000000000000000000000000000000000000000000"
                .parse()
                .expect("a well-formed preimage"),
            fee: Amount::from_msats(0),
            route: LightningRoute::Internal,
        }
        .is_final()
    );
}

#[test]
fn ln_send_state_refunded_is_final() {
    assert!(LnSendState::Refunded.is_final());
}

#[test]
fn ln_send_state_failed_is_final() {
    assert!(
        LnSendState::Failed {
            reason: String::new(),
        }
        .is_final()
    );
}

#[test]
fn ln_receive_state_created_is_not_final() {
    assert!(!LnReceiveState::Created.is_final());
}

#[test]
fn ln_receive_state_waiting_for_payment_is_not_final() {
    assert!(!LnReceiveState::WaitingForPayment.is_final());
}

#[test]
fn ln_receive_state_funded_is_not_final() {
    assert!(!LnReceiveState::Funded.is_final());
}

#[test]
fn ln_receive_state_claimed_is_final() {
    assert!(LnReceiveState::Claimed.is_final());
}

#[test]
fn ln_receive_state_canceled_is_final() {
    assert!(
        LnReceiveState::Canceled {
            reason: String::new(),
        }
        .is_final()
    );
}

#[test]
fn ln_receive_state_expired_is_final() {
    assert!(LnReceiveState::Expired.is_final());
}

#[test]
fn ln_receive_state_failed_is_final() {
    assert!(LnReceiveState::Failed.is_final());
}

/// The mainnet fixture from `types/invoice.rs`: 25 mBTC, expired in 2017.
// The brief's transcription of this and `MAINNET_AMOUNTLESS` below dropped a few characters
// each, breaking their bech32 checksum; both are corrected here to the byte-exact fixtures
// `types/invoice.rs` already parses and tests against (`MAINNET_25M` there).
const MAINNET_EXPIRED: &str = "lnbc25m1pvjluezpp5qqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqqqsyqcyq5rqwzqfqypqdq5vdhkven9v5sxyetpdeessp5zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zygs9q5sqqqqqqqqqqqqqqqpqsq67gye39hfg3zd8rgc80k32tvy9xk2xunwm5lzexnvpx6fd77en8qaq424dxgt56cag2dpt359k3ssyhetktkpqh24jqnjyw6uqd08sgptq44qu";
/// An amountless mainnet invoice, from the same file.
const MAINNET_AMOUNTLESS: &str = "lnbc1pj48ugqdq0dehjqctdda6kuaqpp5yg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3qsp5xvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxves9qrsgqcqzyswm4efuu52zkzgrcc35fra9fmvj7s9ppxmej85s83hjkh7crcy9vqlradwalsmq40knf3552panjvlhjlrfazmvs86krxuaygut8v30sq0y0422";

fn regtest(text: &str) -> Bolt11Invoice {
    text.parse().expect("a valid invoice")
}

#[test]
fn preflight_refuses_an_amountless_invoice_first() {
    let err =
        preflight(&regtest(MAINNET_AMOUNTLESS), crate::Network::Regtest).expect_err("amountless");
    assert_eq!(err.code, crate::ErrorCode::AmountlessInvoice);
}

#[test]
fn preflight_reports_a_network_mismatch_with_details() {
    let err = preflight(&regtest(SEND_INVOICE), crate::Network::Bitcoin).expect_err("bcrt");
    assert_eq!(err.code, crate::ErrorCode::NetworkMismatch);
    match err.detail() {
        Some(crate::ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        }) => {
            assert_eq!(*expected, crate::Network::Bitcoin);
            assert_eq!(compatible, &vec![crate::Network::Regtest]);
            assert_eq!(observed_prefix, "bcrt");
        }
        other => panic!("expected NetworkMismatch details, got {other:?}"),
    }
}

#[test]
fn a_tb_invoice_is_compatible_with_either_public_testnet() {
    // No `tb` fixture exists, so the expansion is checked directly.
    assert_eq!(
        compatible_networks(Some(crate::Network::Testnet)),
        vec![crate::Network::Testnet, crate::Network::Testnet4]
    );
    assert_eq!(compatible_networks(None), Vec::<crate::Network>::new());
    assert_eq!(
        compatible_networks(Some(crate::Network::Signet)),
        vec![crate::Network::Signet]
    );
}

#[test]
fn preflight_refuses_an_expired_invoice_as_invalid_input() {
    let err = preflight(&regtest(MAINNET_EXPIRED), crate::Network::Bitcoin).expect_err("expired");
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);
}

#[test]
fn preflight_checks_expiry_last() {
    // The regtest fixture expired in 2023, so on a matching network the expiry is the only
    // refusal left, which is what proves the amount and network checks ran before it.
    let err = preflight(&regtest(SEND_INVOICE), crate::Network::Regtest).expect_err("expired");
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);
    assert_eq!(
        regtest(SEND_INVOICE).amount(),
        Some(Amount::from_msats(100_000))
    );
}

#[test]
fn a_description_longer_than_bolt11_allows_is_invalid_input() {
    assert!(check_description("coffee").is_ok());
    assert!(check_description(&"x".repeat(639)).is_ok());
    assert_eq!(
        check_description(&"x".repeat(640))
            .expect_err("too long")
            .code,
        crate::ErrorCode::InvalidInput
    );
    // Bytes, not characters: a three-byte character counts three times.
    assert_eq!(
        check_description(&"€".repeat(214))
            .expect_err("too long")
            .code,
        crate::ErrorCode::InvalidInput
    );
}

/// Terms for a plan whose terms nothing here reads.
fn v2_terms() -> Terms {
    Terms::V2 {
        gateway: "https://gateway.example".parse().expect("a gateway url"),
        send_fee: PaymentFee {
            base: fedimint_core::Amount::ZERO,
            parts_per_million: 0,
        },
        expiration_delta: 0,
    }
}

#[test]
fn the_fee_breakdown_is_built_from_the_shared_fee_quote() {
    use fedimint_client_module::transaction::FeeQuote;
    use fedimint_core::module::Amounts;

    let quote = FeeQuote {
        input: Amounts::new_bitcoin(fedimint_core::Amount::from_msats(10)),
        output: Amounts::new_bitcoin(fedimint_core::Amount::from_msats(35)),
        dust: Amounts::new_bitcoin(fedimint_core::Amount::from_msats(5)),
    };
    let plan = plan_of(
        Amount::from_msats(1_000),
        Amount::from_msats(25),
        &quote,
        Amount::from_msats(100_000),
        LightningRoute::Internal,
        v2_terms(),
    )
    .expect("a plan");
    assert_eq!(
        plan.breakdown,
        LnFeeBreakdown {
            gateway: Amount::from_msats(1_000),
            lightning_module: Amount::from_msats(25),
            primary_module: Amount::from_msats(20),
            dust: Amount::from_msats(5),
        }
    );
    assert_eq!(plan.fee, Amount::from_msats(1_050));
    assert_eq!(plan.total, Amount::from_msats(101_050));
}

#[test]
fn a_fee_quote_below_the_modules_own_fee_is_internal() {
    use fedimint_client_module::transaction::FeeQuote;

    let err = plan_of(
        Amount::from_msats(0),
        Amount::from_msats(25),
        &FeeQuote::ZERO,
        Amount::from_msats(1),
        LightningRoute::Internal,
        v2_terms(),
    )
    .expect_err("inconsistent");
    assert_eq!(err.code, crate::ErrorCode::Internal);
}

fn a_quote(expires_at: u64) -> LnQuoteInner {
    LnQuoteInner {
        federation_id: fedimint_core::config::FederationId::dummy(),
        invoice: regtest(SEND_INVOICE),
        invoice_amount: Amount::from_msats(100_000),
        plan: Plan {
            breakdown: LnFeeBreakdown {
                gateway: Amount::from_msats(0),
                lightning_module: Amount::from_msats(0),
                primary_module: Amount::from_msats(0),
                dust: Amount::from_msats(0),
            },
            fee: Amount::from_msats(0),
            total: Amount::from_msats(100_000),
            route: LightningRoute::Internal,
            terms: v2_terms(),
        },
        expires_at: Timestamp::from_epoch_millis(expires_at),
    }
}

#[test]
fn network_refusal_carries_the_regtest_invoices_networks() {
    let quote = a_quote(0);
    let err = network_refusal(&quote, crate::Network::Testnet4);
    assert_eq!(err.code, crate::ErrorCode::NetworkMismatch);
    match err.detail() {
        Some(crate::ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        }) => {
            assert_eq!(*expected, crate::Network::Testnet4);
            assert_eq!(compatible, &vec![crate::Network::Regtest]);
            assert_eq!(observed_prefix, "bcrt");
        }
        other => panic!("expected NetworkMismatch details, got {other:?}"),
    }
}

#[test]
fn a_quote_is_executable_until_it_expires_and_only_on_its_federation() {
    let quote = a_quote(1_000);
    let id = fedimint_core::config::FederationId::dummy();
    assert!(ensure_executable(&quote, id, 999).is_ok());
    assert!(ensure_executable(&quote, id, 1_000).is_ok());
    let err = ensure_executable(&quote, id, 1_001).expect_err("expired");
    assert_eq!(err.code, crate::ErrorCode::QuoteExpired);
    match err.detail() {
        Some(crate::ErrorDetails::QuoteExpired {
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
        crate::ErrorCode::InvalidInput
    );
}

#[test]
fn quote_accessors_read_the_frozen_plan() {
    let quote = LnQuote::new(a_quote(5));
    assert_eq!(quote.invoice_amount(), Amount::from_msats(100_000));
    assert_eq!(quote.fee(), Amount::from_msats(0));
    assert_eq!(quote.total(), Amount::from_msats(100_000));
    assert_eq!(quote.route(), LightningRoute::Internal);
    assert_eq!(quote.expires_at(), Timestamp::from_epoch_millis(5));
    assert_eq!(quote.fee_breakdown().gateway, Amount::from_msats(0));
}

#[test]
fn the_error_helpers_carry_their_details() {
    match quote_changed(Amount::from_msats(10), Amount::from_msats(12)).detail() {
        Some(crate::ErrorDetails::QuoteTermsChanged {
            quoted_total,
            current_total,
        }) => {
            assert_eq!(*quoted_total, Amount::from_msats(10));
            assert_eq!(*current_total, Amount::from_msats(12));
        }
        other => panic!("expected QuoteTermsChanged, got {other:?}"),
    }
    match insufficient(Amount::from_msats(10), Amount::from_msats(3)).detail() {
        Some(crate::ErrorDetails::InsufficientBalance {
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
        crate::ErrorCode::QuoteExpired
    );
    assert_eq!(
        gateway_unavailable("offline").code,
        crate::ErrorCode::GatewayUnavailable
    );
    assert_eq!(
        unreachable("down").code,
        crate::ErrorCode::FederationUnreachable
    );
}

/// The refusal a v1 mint gives a dry run for 1,180,000 msat against nine 131,072 msat notes.
/// It sets five of the notes aside to consolidate first, so the amounts it reports are what
/// was left to fund and what the other four notes covered, not the payment or the balance.
fn short_after_consolidating() -> TransactionSubmitError {
    TransactionSubmitError::InsufficientFunds(InsufficientBalanceError {
        requested_amount: fedimint_core::Amount::from_msats(524_640),
        total_amount: fedimint_core::Amount::from_msats(524_288),
    })
}

#[test]
fn a_fee_quote_shortfall_reports_the_payment_and_the_balance_not_the_mints_remainder() {
    let required = Amount::from_msats(1_180_000);
    let balance = Amount::from_msats(1_179_648);
    let err = fee_quote_refusal(
        &short_after_consolidating(),
        Shortfall::Balance,
        required,
        Some(balance),
        "could not quote",
    );
    assert_eq!(err.code, crate::ErrorCode::InsufficientBalance);
    match err.detail() {
        Some(crate::ErrorDetails::InsufficientBalance {
            required: reported,
            available,
        }) => {
            assert_eq!(*reported, required);
            assert_eq!(*available, balance);
        }
        other => panic!("expected InsufficientBalance, got {other:?}"),
    }
}

#[test]
fn a_fee_quote_shortfall_carries_no_figures_that_would_not_show_it() {
    let required = Amount::from_msats(1_180_000);
    // The balance could not be read, or it covers the amount and only the mint's own fee
    // tips it over: either way the pair would not show a shortfall.
    for available in [None, Some(required), Some(Amount::from_msats(1_180_100))] {
        let err = fee_quote_refusal(
            &short_after_consolidating(),
            Shortfall::Balance,
            required,
            available,
            "could not quote",
        );
        assert_eq!(err.code, crate::ErrorCode::InsufficientBalance);
        assert!(err.detail().is_none(), "{:?}", err.detail());
    }
}

#[test]
fn a_claim_fee_quote_shortfall_is_an_amount_problem() {
    // Funding a receive's claim fee: the amount is the problem, not the balance.
    let err = fee_quote_refusal(
        &short_after_consolidating(),
        Shortfall::Amount,
        Amount::from_msats(10),
        None,
        "could not quote",
    );
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);
    assert!(err.detail().is_none());
}

#[test]
fn any_other_fee_quote_failure_keeps_its_whole_cause_chain() {
    // `TransactionSubmitError::PrimaryModule` prints only "The primary module failed" and
    // keeps the reason behind `source()`, so the message has to carry the chain.
    let unrelated =
        TransactionSubmitError::PrimaryModule(ClientModuleError::other("the federation timed out"));
    for shortfall in [Shortfall::Balance, Shortfall::Amount] {
        let err = fee_quote_refusal(
            &unrelated,
            shortfall,
            Amount::from_msats(10),
            None,
            "could not quote the funding fee",
        );
        assert_eq!(err.code, crate::ErrorCode::Internal);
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
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_send_reads_its_details_back_through_the_engine() {
    use crate::db::{federation_namespace, in_memory_root};
    use crate::federation::FederationInner;
    use crate::operation::{Driver, kinds};

    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let details = send_details();
    let id = fedimint_core::core::OperationId([4u8; 32]);
    let operation = federation
        .create_operation(
            id,
            kinds::LN_SEND,
            "lnv2",
            &wire::LnSendDetailsWire::from(&details),
            Arc::new(LnSendDriver) as Arc<dyn Driver<LnSendState>>,
        )
        .await
        .expect("create");
    assert_eq!(operation.details().await.expect("details"), details);

    // The lookup path hands the same record to the same driver.
    let any = federation
        .operation(id)
        .await
        .expect("lookup")
        .expect("recorded");
    assert_eq!(any.kind(), crate::OperationKind::LnSend);
    let typed = any.as_ln_send().expect("a typed handle");
    assert_eq!(typed.details().await.expect("details"), details);
    // No client behind a detached federation: observing the state is refused, not faked.
    assert_eq!(
        typed.state().await.expect_err("no client").code,
        crate::ErrorCode::FederationClosed
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_final_state_is_read_without_a_client() {
    use crate::db::{federation_namespace, in_memory_root};
    use crate::federation::FederationInner;
    use crate::operation::{Driver, kinds};

    let db = federation_namespace(&in_memory_root(), [2u8; 32]);
    let federation = FederationInner::detached(db, true);
    let id = fedimint_core::core::OperationId([5u8; 32]);
    let operation = federation
        .create_operation(
            id,
            kinds::LN_RECEIVE,
            "lnv2",
            &wire::LnReceiveDetailsWire::from(&receive_details()),
            Arc::new(LnReceiveDriver) as Arc<dyn Driver<LnReceiveState>>,
        )
        .await
        .expect("create");
    operation
        .inner()
        .record_final_state(wire::encode_receive_state(&LnReceiveState::Claimed).expect("encode"))
        .await
        .expect("record");
    assert_eq!(
        operation.state().await.expect("state"),
        LnReceiveState::Claimed
    );
}

// The three futures are awaited from spawned tasks by applications, so each must stay
// `Send`. The check is done by the type checker: `check` is never called, only named, and
// a non-`Send` future fails to compile it. `fee_quote_failure` once took a trait object
// without `Send + Sync`, which made every one of these futures non-`Send`.
#[test]
fn quote_send_and_receive_futures_are_send() {
    fn assert_send<T: Send>(_: T) {}
    fn check(lightning: &Lightning, invoice: &Bolt11Invoice, quote: LnQuote, amount: Amount) {
        assert_send(lightning.quote(invoice));
        assert_send(lightning.send(quote));
        assert_send(lightning.receive(amount, ""));
    }
    let _: fn(&Lightning, &Bolt11Invoice, LnQuote, Amount) = check;
}
