use super::*;
use crate::{Amount, ErrorDetails};

fn fee() -> Amount {
    Amount::from_msats(1_050)
}

fn route() -> LightningRoute {
    LightningRoute::Gateway {
        gateway_id: "0218845781f631c48f1c9709e23092067d06837f30aa0cd0544ac887fe91ddd166"
            .parse()
            .expect("a gateway id"),
    }
}

#[test]
fn send_states_fold_onto_the_send_lifecycle() {
    let cases = [
        (SendOperationState::Funding, false, LnSendState::Created),
        (SendOperationState::Funded, true, LnSendState::Funded),
        (SendOperationState::Refunding, true, LnSendState::Funded),
        (SendOperationState::Refunded, true, LnSendState::Refunded),
        (
            SendOperationState::Success([0x33; 32]),
            true,
            LnSendState::Success {
                preimage: Preimage::from_bytes([0x33; 32]),
                fee: fee(),
                route: route(),
            },
        ),
    ];
    for (upstream, funded_before, expected) in cases {
        assert_eq!(
            map_send(&upstream, funded_before, fee(), &route()),
            SendStep::State(expected)
        );
    }
}

/// `Failure` before funding is the rejected funding transaction, which is where the
/// recovery of the notes it selected starts; ending on `Refunded` here would promise they
/// are spendable again before anything has established it. After funding it is the
/// contract's refund having failed, which nothing later will mend.
#[test]
fn a_failure_before_funding_settles_and_after_it_is_a_failure() {
    assert_eq!(
        map_send(&SendOperationState::Failure, false, fee(), &route()),
        SendStep::FundingRejected
    );
    assert!(matches!(
        map_send(&SendOperationState::Failure, true, fee(), &route()),
        SendStep::State(LnSendState::Failed { .. })
    ));
}

/// lnv2 reports `Refunded` only once the contract's refund went through, so it needs no
/// settle of its own.
#[test]
fn a_contract_refund_ends_the_send_without_settling() {
    assert_eq!(
        map_send(&SendOperationState::Refunded, true, fee(), &route()),
        SendStep::State(LnSendState::Refunded)
    );
}

#[test]
fn only_funding_advances_the_phase() {
    assert_eq!(send_phase(&SendOperationState::Funding), 0);
    assert_eq!(send_phase(&SendOperationState::Funded), PHASE_FUNDED);
    assert_eq!(send_phase(&SendOperationState::Refunding), PHASE_FUNDED);
    assert_eq!(
        send_phase(&SendOperationState::Success([0; 32])),
        PHASE_FUNDED
    );
    assert_eq!(send_phase(&SendOperationState::Refunded), PHASE_FUNDED);
    assert_eq!(send_phase(&SendOperationState::Failure), 0);
}

#[test]
fn receive_states_fold_onto_the_receive_lifecycle() {
    let cases = [
        (
            ReceiveOperationState::Pending,
            LnReceiveState::WaitingForPayment,
        ),
        (ReceiveOperationState::Claiming, LnReceiveState::Funded),
        (ReceiveOperationState::Claimed, LnReceiveState::Claimed),
        (ReceiveOperationState::Expired, LnReceiveState::Expired),
        (ReceiveOperationState::Failure, LnReceiveState::Failed),
        (ReceiveOperationState::Uneconomical, LnReceiveState::Failed),
    ];
    for (upstream, expected) in cases {
        assert_eq!(map_receive(&upstream), expected);
    }
}

const GATEWAY_ID: &str = "0218845781f631c48f1c9709e23092067d06837f30aa0cd0544ac887fe91ddd166";
const REGTEST_INVOICE: &str = "lnbcrt1u1pj48ugqdq2vdhkven9v5pp5g3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zqsp5242424242424242424242424242424242424242424242424242s9qrsgqcqzys2reg4wsryjt5w8z33ugydecgfmgyvtttwa7e0yzlm803z203j9hqspa4lr6m09cd808xkw9uh4sxc8wf3w6k0gaf5zrqm7zhcxug0vqqpdkpja";

fn outgoing_meta(contract_msats: u64, custom_meta: serde_json::Value) -> serde_json::Value {
    // `all_zeros` is the `bitcoin::hashes::Hash` trait's; `TransactionId` is a hash newtype.
    use fedimint_core::bitcoin::hashes::Hash;
    use fedimint_lnv2_common::contracts::{OutgoingContract, PaymentImage};

    let key: fedimint_core::secp256k1::PublicKey = GATEWAY_ID.parse().expect("a key");
    let invoice: fedimint_ln_common::lightning_invoice::Bolt11Invoice =
        REGTEST_INVOICE.parse().expect("an invoice");
    let contract = OutgoingContract {
        payment_image: PaymentImage::Hash(*invoice.payment_hash()),
        amount: fedimint_core::Amount::from_msats(contract_msats),
        expiration: 0,
        claim_pk: key,
        refund_pk: key,
        ephemeral_pk: key,
    };
    serde_json::to_value(LightningOperationMeta::Send(SendOperationMeta {
        change_outpoint_range: fedimint_core::OutPointRange::new_single(
            fedimint_core::TransactionId::all_zeros(),
            0,
        )
        .expect("a range"),
        gateway: SafeUrl::parse("http://127.0.0.1:1/").expect("a url"),
        contract,
        invoice: fedimint_lnv2_common::LightningInvoice::Bolt11(invoice),
        custom_meta,
    }))
    .expect("serialises")
}

/// A v2 receive log entry, `commitment.amount` set to `net_credit_msats` and `refund_pk` to
/// `GATEWAY_ID`. The payment image and ciphertext are opaque to `backfill` (nothing here
/// ever checks or decrypts them), so they are fixed, syntactically valid values rather than
/// a fresh encryption.
fn incoming_meta(net_credit_msats: u64, custom_meta: serde_json::Value) -> serde_json::Value {
    const PAYMENT_HASH: &str = "107661134f21fc7c02223d50ab9eb3600bc3ffc3712423a1e47bb1f9a9dbf55f";
    const CIPHERTEXT_PK: &str = "b2d3ced866057f6caf291f81630301571816663a5189aab23d06d0a1140e86f12232b0c2200513f942db0978a50f09d3";
    const CIPHERTEXT_SIGNATURE: &str = "abcc29588c6342a99d036733ae838445eb78154452a6eea4492f63a5f512182a2ac9840f779b696b19117a204149216d0e58ad3a0f3d01f404bd0697c27c8aa7aee02a84de30c9f9d90e2eb714f5922efb2768f18a31961108a757afc88089ed";
    serde_json::json!({
        "Receive": {
            "gateway": "http://127.0.0.1:1/",
            "contract": {
                "commitment": {
                    "payment_image": { "Hash": PAYMENT_HASH },
                    "amount": net_credit_msats,
                    "expiration": 2_000_000_000u64,
                    "claim_pk": GATEWAY_ID,
                    "refund_pk": GATEWAY_ID,
                    "ephemeral_pk": GATEWAY_ID,
                },
                "ciphertext": {
                    "encrypted_preimage": vec![0u8; 32],
                    "pk": CIPHERTEXT_PK,
                    "signature": CIPHERTEXT_SIGNATURE,
                },
            },
            "invoice": { "Bolt11": REGTEST_INVOICE },
            "custom_meta": custom_meta,
        }
    })
}

#[test]
fn a_send_log_entry_backfills_a_send_record() {
    let claimed = backfill(&outgoing_meta(101_000, serde_json::Value::Null), 9).expect("claimed");
    assert_eq!(claimed.kind, crate::operation::kinds::LN_SEND);
    let details = wire::decode_send_details(&claimed.details).expect("decodes");
    assert_eq!(details.invoice_amount, Amount::from_msats(100_000));
    assert_eq!(details.fee, Amount::from_msats(1_000));
    assert_eq!(details.total, Amount::from_msats(101_000));
    assert_eq!(details.route, route());
    assert_eq!(details.created_at.epoch_millis(), 9);
}

#[test]
fn a_contract_below_the_invoice_amount_is_not_claimed() {
    assert!(backfill(&outgoing_meta(1, serde_json::Value::Null), 0).is_none());
    assert!(backfill(&serde_json::Value::Null, 0).is_none());
}

#[test]
fn a_send_log_entry_with_an_sdk_copy_uses_the_copys_fee_and_total() {
    let copy = wire::LnSendDetailsWire {
        invoice: REGTEST_INVOICE.to_owned(),
        invoice_amount_msats: 100_000,
        fee_msats: 1_500,
        total_msats: 101_500,
        route: wire::RouteWire::Gateway {
            gateway_id: GATEWAY_ID.to_owned(),
        },
        created_at: 1_650_000_000_000,
        gateway_fee_msats: None,
    };
    let meta = outgoing_meta(101_000, custom_meta(&copy).expect("encode"));
    let claimed = backfill(&meta, 9).expect("claimed");
    let details = wire::decode_send_details(&claimed.details).expect("decodes");
    // The copy's figures, not the contract-derived estimate (1_000 / 101_000) the log entry
    // alone would give.
    assert_eq!(details.fee, Amount::from_msats(1_500));
    assert_eq!(details.total, Amount::from_msats(101_500));
}

#[test]
fn a_receive_log_entry_with_an_sdk_copy_uses_the_copys_fee_and_net_credit() {
    let copy = wire::LnReceiveDetailsWire {
        invoice: String::new(),
        description: "coffee".to_owned(),
        requested_amount_msats: 100_000,
        invoice_amount_msats: 100_000,
        fee_msats: 750,
        net_credit_msats: 99_250,
        gateway_id: None,
        expires_at: 0,
        created_at: 1_650_000_000_000,
        reclaim_operation_id: None,
    };
    let meta = incoming_meta(99_500, custom_meta(&copy).expect("encode"));
    let claimed = backfill(&meta, 9).expect("claimed");
    let details = wire::decode_receive_details(&claimed.details).expect("decodes");
    // The copy's figures, not the contract-derived estimate (fee 500, net credit 99_500)
    // the log entry alone would give.
    assert_eq!(details.fee, Amount::from_msats(750));
    assert_eq!(details.net_credit, Amount::from_msats(99_250));
    assert_eq!(details.description, "coffee");
    // The gateway id still comes from upstream's own meta, not the copy's placeholder.
    assert_eq!(details.gateway_id, Some(GATEWAY_ID.parse().expect("id")));
}

fn a_quote() -> LnQuoteInner {
    LnQuoteInner {
        federation_id: fedimint_core::config::FederationId::dummy(),
        invoice: REGTEST_INVOICE.parse().expect("a valid regtest invoice"),
        invoice_amount: Amount::from_msats(100_000),
        plan: Plan {
            breakdown: crate::LnFeeBreakdown {
                gateway: Amount::from_msats(0),
                lightning_module: Amount::from_msats(0),
                primary_module: Amount::from_msats(0),
                dust: Amount::from_msats(0),
            },
            fee: Amount::from_msats(0),
            total: Amount::from_msats(100_000),
            route: route(),
            terms: Terms::V2 {
                gateway: gateway("quoted"),
                send_fee: PaymentFee {
                    base: fedimint_core::Amount::ZERO,
                    parts_per_million: 0,
                },
                expiration_delta: 0,
            },
        },
        expires_at: Timestamp::from_epoch_millis(0),
    }
}

#[test]
fn a_wrong_currency_refusal_on_testnet4_carries_the_regtest_invoices_networks() {
    use fedimint_ln_common::lightning_invoice::Currency;

    let quote = a_quote();
    let err = send_error(
        SendPaymentError::WrongCurrency {
            invoice_currency: Currency::BitcoinTestnet,
            federation_currency: Currency::BitcoinTestnet,
        },
        &quote,
        Network::Testnet4,
        None,
    );
    assert_eq!(err.code, ErrorCode::NetworkMismatch);
    match err.detail() {
        Some(ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        }) => {
            assert_eq!(*expected, Network::Testnet4);
            assert_eq!(compatible, &vec![Network::Regtest]);
            assert_eq!(observed_prefix, "bcrt");
        }
        other => panic!("expected NetworkMismatch details, got {other:?}"),
    }
}

/// What a gateway answers a routing-info request with, receives on or off.
fn routing(receive_enabled: bool) -> RoutingInfo {
    let key: fedimint_core::secp256k1::PublicKey = GATEWAY_ID.parse().expect("a key");
    let fee = PaymentFee {
        base: fedimint_core::Amount::from_msats(1_000),
        parts_per_million: 10_000,
    };
    RoutingInfo {
        lightning_public_key: key,
        lightning_alias: None,
        module_public_key: key,
        send_fee_minimum: fee,
        send_fee_default: fee,
        expiration_delta_minimum: 144,
        expiration_delta_default: 500,
        receive_fee: fee,
        receive_enabled,
    }
}

fn gateway(name: &str) -> SafeUrl {
    format!("https://{name}.example")
        .parse()
        .expect("a gateway url")
}

#[tokio::test]
async fn a_receive_goes_to_the_first_gateway_that_accepts_receives() {
    let (silent, off, on, also_on) = (
        gateway("silent"),
        gateway("off"),
        gateway("on"),
        gateway("also-on"),
    );
    let answer = |asked: SafeUrl| {
        let routing = if asked == off {
            Some(routing(false))
        } else if asked == on || asked == also_on {
            Some(routing(true))
        } else {
            None
        };
        async move { routing }
    };

    // A gateway that does not answer and one with receives off are both passed over, and of
    // the two that accept receives the one registered first is taken.
    let registered = vec![silent.clone(), off.clone(), on.clone(), also_on.clone()];
    let (chosen, info) = receive_gateway(registered, &answer)
        .await
        .expect("a gateway accepts receives");
    assert_eq!(chosen, on);
    assert!(info.receive_enabled);

    assert_eq!(
        receive_gateway(vec![silent.clone(), off.clone()], &answer)
            .await
            .expect_err("the only gateway that answers has receives off"),
        SelectGatewayError::NoGatewayAcceptsReceives
    );
    assert_eq!(
        receive_gateway(vec![silent.clone()], &answer)
            .await
            .expect_err("no gateway answers"),
        SelectGatewayError::GatewaysUnresponsive
    );
    assert_eq!(
        receive_gateway(Vec::new(), &answer)
            .await
            .expect_err("no gateway is registered"),
        SelectGatewayError::NoGatewaysAvailable
    );
}

#[test]
fn a_gateway_that_cannot_be_selected_is_a_gateway_problem() {
    for refusal in [
        SelectGatewayError::NoGatewaysAvailable,
        SelectGatewayError::GatewaysUnresponsive,
        SelectGatewayError::NoGatewayAcceptsReceives,
    ] {
        assert_eq!(select_error(refusal).code, ErrorCode::GatewayUnavailable);
    }
    assert_eq!(
        select_error(SelectGatewayError::FailedToRequestGateways(
            "down".to_owned()
        ))
        .code,
        ErrorCode::FederationUnreachable
    );
}

#[test]
fn a_gateway_that_cannot_be_connected_to_is_reported_with_the_reason() {
    let sending = send_error(
        SendPaymentError::FailedToConnectToGateway("connection refused".to_owned()),
        &a_quote(),
        Network::Regtest,
        None,
    );
    let receiving = receive_error(ReceiveError::FailedToConnectToGateway(
        "connection refused".to_owned(),
    ));
    for err in [sending, receiving] {
        assert_eq!(err.code, ErrorCode::GatewayUnavailable);
        assert!(
            err.message.contains("connection refused"),
            "{}",
            err.message
        );
    }
}

#[test]
fn a_gateway_with_receives_turned_off_is_a_gateway_problem() {
    assert_eq!(
        receive_error(ReceiveError::ReceiveDisabled).code,
        ErrorCode::GatewayUnavailable
    );
    assert_eq!(
        receive_error(ReceiveError::AmountTooSmall).code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn a_payment_the_mint_cannot_fund_reports_the_quoted_total_and_the_balance() {
    use fedimint_client_module::error::InsufficientBalanceError;

    // What mintv2 reports: what the funding transaction still needed and the balance it
    // held then. Neither is a figure the refusal carries.
    let short = SendPaymentError::InsufficientFunds(InsufficientBalanceError {
        requested_amount: fedimint_core::Amount::from_msats(99_900),
        total_amount: fedimint_core::Amount::from_msats(99_700),
    });
    let quote = a_quote();
    let balance = Amount::from_msats(99_648);

    let err = send_error(short.clone(), &quote, Network::Regtest, Some(balance));
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    match err.detail() {
        Some(ErrorDetails::InsufficientBalance {
            required,
            available,
        }) => {
            assert_eq!(*required, quote.plan.total);
            assert_eq!(*available, balance);
        }
        other => panic!("expected InsufficientBalance, got {other:?}"),
    }

    // A balance that could not be read leaves the refusal without figures.
    let err = send_error(short, &quote, Network::Regtest, None);
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    assert!(err.detail().is_none(), "{:?}", err.detail());
}

#[test]
fn any_other_funding_failure_keeps_its_cause() {
    use fedimint_client_module::TransactionSubmitError;

    // Upstream renders any other funding failure with `fmt_compact` before it reaches the
    // SDK.
    let other = send_error(
        SendPaymentError::FailedToFundPayment(
            TransactionSubmitError::TransactionTooLarge { size: 9, max: 8 }
                .fmt_compact()
                .to_string(),
        ),
        &a_quote(),
        Network::Regtest,
        None,
    );
    assert_eq!(other.code, ErrorCode::Internal);
    assert!(
        other.message.contains("The transaction is 9 bytes"),
        "{}",
        other.message
    );
}

#[test]
fn send_contract_and_gateway_fee_adds_the_gateways_cut_to_the_amount() {
    let send_fee = PaymentFee {
        base: fedimint_core::Amount::from_msats(1_000),
        parts_per_million: 10_000,
    };
    let (contract_amount, gateway_fee) =
        send_contract_and_gateway_fee(Amount::from_msats(100_000), send_fee)
            .expect("a contract amount and gateway fee");
    // Base 1_000 plus one percent of 100_000 (parts_per_million 10_000): 2_000 msat, added on
    // top of the amount to make the contract the payment funds.
    assert_eq!(gateway_fee, Amount::from_msats(2_000));
    assert_eq!(contract_amount, Amount::from_msats(102_000));
}

#[test]
fn send_contract_and_gateway_fee_accepts_the_limit_itself() {
    assert!(
        send_contract_and_gateway_fee(Amount::from_msats(100_000), PaymentFee::SEND_FEE_LIMIT)
            .is_ok()
    );
}

/// A fee over the limit in either component is refused before the quote, including the one
/// that saturates the contract at `u64::MAX` msat and would otherwise abort the process inside
/// `send_fee_quote`.
#[test]
fn send_contract_and_gateway_fee_refuses_a_fee_over_the_limit() {
    let limit = PaymentFee::SEND_FEE_LIMIT;
    let over = [
        PaymentFee {
            base: fedimint_core::Amount::from_msats(limit.base.msats + 1),
            ..limit
        },
        PaymentFee {
            parts_per_million: limit.parts_per_million + 1,
            ..limit
        },
        PaymentFee {
            base: fedimint_core::Amount::from_msats(u64::MAX),
            parts_per_million: u64::MAX,
        },
    ];
    for send_fee in over {
        let err = send_contract_and_gateway_fee(Amount::from_msats(100_000), send_fee)
            .expect_err("a fee over the limit");
        assert_eq!(err.code, ErrorCode::GatewayUnavailable, "{send_fee:?}");
    }
}

#[test]
fn receive_contract_and_gateway_fee_takes_the_gateways_cut_off_the_amount() {
    let receive_fee = PaymentFee {
        base: fedimint_core::Amount::from_msats(1_000),
        parts_per_million: 10_000,
    };
    let (contract_amount, gateway_fee) =
        receive_contract_and_gateway_fee(Amount::from_msats(100_000), receive_fee)
            .expect("a contract amount and gateway fee");
    // Base 1_000 plus one percent of 100_000 (parts_per_million 10_000): 2_000 msat, taken
    // off the amount to leave the contract the gateway actually funds.
    assert_eq!(gateway_fee, Amount::from_msats(2_000));
    assert_eq!(contract_amount, Amount::from_msats(98_000));
}
