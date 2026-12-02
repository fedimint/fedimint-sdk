use fedimint_api_client::api::FederationError;
use fedimint_client_module::error::OperationAlreadyExistsError;
use fedimint_core::db::DatabaseError;
use fedimint_ln_client::pay::GatewayPayError;

use super::*;
use crate::Amount;

const GATEWAY_ID: &str = "0218845781f631c48f1c9709e23092067d06837f30aa0cd0544ac887fe91ddd166";
const REGTEST_INVOICE: &str = "lnbcrt1u1pj48ugqdq2vdhkven9v5pp5g3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zqsp5242424242424242424242424242424242424242424242424242s9qrsgqcqzys2reg4wsryjt5w8z33ugydecgfmgyvtttwa7e0yzlm803z203j9hqspa4lr6m09cd808xkw9uh4sxc8wf3w6k0gaf5zrqm7zhcxug0vqqpdkpja";

fn fee() -> Amount {
    Amount::from_msats(1_050)
}

fn gateway_route() -> LightningRoute {
    LightningRoute::Gateway {
        gateway_id: GATEWAY_ID.parse().expect("a gateway id"),
    }
}

#[test]
fn v1_payment_operation_id_hashes_the_payment_hash_and_the_little_endian_index() {
    let payment_hash = sha256::Hash::from_byte_array([0xab; 32]);
    let mut expected_bytes = [0u8; 34];
    expected_bytes[0..32].copy_from_slice(&payment_hash.to_byte_array());
    expected_bytes[32..34].copy_from_slice(&1u16.to_le_bytes());
    let expected = OperationId(sha256::Hash::hash(&expected_bytes).to_byte_array());
    assert_eq!(v1_payment_operation_id(&payment_hash, 1), expected);
}

#[test]
fn ln_pay_states_fold_onto_the_send_lifecycle() {
    let cases = [
        (LnPayState::Created, LnSendState::Created),
        (LnPayState::Funded { block_height: 7 }, LnSendState::Funded),
        (LnPayState::AwaitingChange, LnSendState::Funded),
        (
            LnPayState::WaitingForRefund {
                error_reason: "no route".to_owned(),
            },
            LnSendState::Funded,
        ),
        (
            LnPayState::Refunded {
                gateway_error: GatewayPayError::OutgoingContractError,
            },
            LnSendState::Refunded,
        ),
        (
            LnPayState::UnexpectedError {
                error_message: "boom".to_owned(),
            },
            LnSendState::Failed {
                reason: "boom".to_owned(),
            },
        ),
    ];
    for (upstream, expected) in cases {
        assert_eq!(
            map_ln_pay(&upstream, fee(), &gateway_route()).expect("maps"),
            SendStep::State(expected),
            "{upstream:?}"
        );
    }
}

/// The whole point of `SendStep`: upstream calls a rejected funding transaction an ending,
/// and this mapping refuses to. `Refunded` here would promise the notes the transaction
/// selected are spendable again at a moment when nothing has established that.
#[test]
fn a_rejected_funding_is_not_an_ending_on_the_gateway_route() {
    assert_eq!(
        map_ln_pay(&LnPayState::Canceled, fee(), &gateway_route()).expect("maps"),
        SendStep::FundingRejected,
    );
}

/// The contract's own refund is the opposite case: upstream reports it only once it went
/// through, so there is nothing left to settle and it ends the send directly.
#[test]
fn a_contract_refund_ends_the_send_without_settling() {
    assert_eq!(
        map_ln_pay(
            &LnPayState::Refunded {
                gateway_error: GatewayPayError::OutgoingContractError,
            },
            fee(),
            &gateway_route(),
        )
        .expect("maps"),
        SendStep::State(LnSendState::Refunded),
    );
}

#[test]
fn a_v1_success_parses_the_hex_preimage_and_carries_the_quoted_terms() {
    let mapped = map_ln_pay(
        &LnPayState::Success {
            preimage: "11".repeat(32),
        },
        fee(),
        &gateway_route(),
    )
    .expect("maps");
    assert_eq!(
        mapped,
        SendStep::State(LnSendState::Success {
            preimage: Preimage::from_bytes([0x11; 32]),
            fee: fee(),
            route: gateway_route(),
        })
    );
}

#[test]
fn a_v1_success_with_an_unparsable_preimage_is_internal() {
    let err = map_ln_pay(
        &LnPayState::Success {
            preimage: "not hex".to_owned(),
        },
        fee(),
        &gateway_route(),
    )
    .expect_err("refused");
    assert_eq!(err.code, ErrorCode::Internal);
}

#[test]
fn internal_pay_states_fold_onto_the_send_lifecycle() {
    use fedimint_ln_client::incoming::IncomingSmError;

    let error = IncomingSmError::TimeoutFetchingOffer {
        payment_hash: fedimint_core::bitcoin::hashes::Hash::hash(b"x"),
    };
    let cases = [
        (InternalPayState::Funding, LnSendState::Created),
        (
            InternalPayState::Preimage(fedimint_ln_common::contracts::Preimage([0x22; 32])),
            LnSendState::Success {
                preimage: Preimage::from_bytes([0x22; 32]),
                fee: fee(),
                route: LightningRoute::Internal,
            },
        ),
        (
            InternalPayState::RefundSuccess {
                out_points: Vec::new(),
                error: error.clone(),
            },
            LnSendState::Refunded,
        ),
        (
            InternalPayState::RefundError {
                error_message: "stuck".to_owned(),
                error,
            },
            LnSendState::Failed {
                reason: "stuck".to_owned(),
            },
        ),
        (
            InternalPayState::UnexpectedError("odd".to_owned()),
            LnSendState::Failed {
                reason: "odd".to_owned(),
            },
        ),
    ];
    for (upstream, expected) in cases {
        assert_eq!(
            map_internal_pay(&upstream, fee(), &LightningRoute::Internal),
            SendStep::State(expected),
            "{upstream:?}"
        );
    }
}

/// The internal route's own funding rejection, gated for the same reason the gateway
/// route's is: `FundingFailed` is where the recovery starts, not where it ended.
#[test]
fn a_rejected_funding_is_not_an_ending_on_the_internal_route() {
    use fedimint_ln_client::incoming::IncomingSmError;

    let error = IncomingSmError::TimeoutFetchingOffer {
        payment_hash: fedimint_core::bitcoin::hashes::Hash::hash(b"x"),
    };
    assert_eq!(
        map_internal_pay(
            &InternalPayState::FundingFailed { error },
            fee(),
            &LightningRoute::Internal,
        ),
        SendStep::FundingRejected,
    );
}

#[test]
fn receive_states_fold_onto_the_receive_lifecycle() {
    use fedimint_ln_client::receive::LightningReceiveError;

    let waiting = UpstreamReceiveState::WaitingForPayment {
        invoice: String::new(),
        timeout: core::time::Duration::from_secs(1),
    };
    let cases = [
        (
            UpstreamReceiveState::Created,
            false,
            LnReceiveState::Created,
        ),
        (waiting, false, LnReceiveState::WaitingForPayment),
        (UpstreamReceiveState::Funded, false, LnReceiveState::Funded),
        (
            UpstreamReceiveState::AwaitingFunds,
            true,
            LnReceiveState::Funded,
        ),
        (UpstreamReceiveState::Claimed, true, LnReceiveState::Claimed),
        (
            UpstreamReceiveState::Canceled {
                reason: LightningReceiveError::Timeout,
            },
            true,
            LnReceiveState::Expired,
        ),
        (
            UpstreamReceiveState::Canceled {
                reason: LightningReceiveError::InvalidPreimage,
            },
            false,
            LnReceiveState::Failed,
        ),
        (
            UpstreamReceiveState::Canceled {
                reason: LightningReceiveError::Rejected,
            },
            false,
            LnReceiveState::Canceled {
                reason: LightningReceiveError::Rejected.to_string(),
            },
        ),
        (
            UpstreamReceiveState::Canceled {
                reason: LightningReceiveError::Rejected,
            },
            true,
            LnReceiveState::Failed,
        ),
    ];
    for (upstream, funded_before, expected) in cases {
        match map_receive(&upstream, funded_before) {
            ReceiveStep::State(state) => assert_eq!(state, expected, "{upstream:?}"),
            ReceiveStep::Reclaim => panic!("{upstream:?} must not ask for a reclaim"),
        }
    }
}

#[test]
fn a_rejected_claim_asks_for_a_retry_whatever_the_phase() {
    use fedimint_ln_client::receive::LightningReceiveError;

    for funded_before in [false, true] {
        let step = map_receive(
            &UpstreamReceiveState::Canceled {
                reason: LightningReceiveError::ClaimRejected,
            },
            funded_before,
        );
        assert!(matches!(step, ReceiveStep::Reclaim));
    }
}

#[test]
fn a_retried_claim_is_funded_until_it_is_claimed_or_fails() {
    use fedimint_ln_client::receive::LightningReceiveError;

    assert_eq!(
        map_reclaim(&UpstreamReceiveState::Created),
        LnReceiveState::Funded
    );
    assert_eq!(
        map_reclaim(&UpstreamReceiveState::Funded),
        LnReceiveState::Funded
    );
    assert_eq!(
        map_reclaim(&UpstreamReceiveState::AwaitingFunds),
        LnReceiveState::Funded
    );
    assert_eq!(
        map_reclaim(&UpstreamReceiveState::Claimed),
        LnReceiveState::Claimed
    );
    for reason in [
        LightningReceiveError::Rejected,
        LightningReceiveError::Timeout,
        LightningReceiveError::ClaimRejected,
        LightningReceiveError::InvalidPreimage,
    ] {
        assert_eq!(
            map_reclaim(&UpstreamReceiveState::Canceled { reason }),
            LnReceiveState::Failed
        );
    }
}

#[test]
fn the_notifiers_active_receive_race_is_retryable() {
    let err = classify_reclaim_refusal(&ReclaimLnReceiveError::StillActive)
        .expect_err("the race is retryable, not definitive");
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(err.message.contains("still active"), "{}", err.message);
}

#[test]
fn any_other_refusal_is_definitive() {
    for refusal in [
        ReclaimLnReceiveError::NotReclaimable,
        ReclaimLnReceiveError::ReceiveKeyUnavailable,
    ] {
        let text = classify_reclaim_refusal(&refusal)
            .expect("a refusal that is not the race is definitive");
        assert_eq!(text, refusal.fmt_compact().to_string());
    }
}

/// A federation request that no guardian answered.
fn no_answer() -> FederationError {
    FederationError {
        method: "block_count".to_owned(),
        params: serde_json::Value::Null,
        general: None,
        peer_errors: Default::default(),
    }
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
            route: gateway_route(),
            terms: Terms::V1 { gateway: None },
        },
        expires_at: Timestamp::from_epoch_millis(7),
    }
}

#[test]
fn a_refused_payment_reports_the_condition_lnv2_reports_for_it() {
    use fedimint_ln_common::lightning_invoice::Currency;

    let quote = a_quote();
    let map = |err: PayBolt11InvoiceError| pay_error(&err, &quote, Network::Regtest, None);

    for already_running in [
        PayBolt11InvoiceError::PreviousPaymentAttemptStillInProgress {
            operation_id: OperationId([1; 32]),
        },
        PayBolt11InvoiceError::FundedContractAlreadyExists {
            contract_id: fedimint_ln_common::contracts::ContractId::from_byte_array([2; 32]),
        },
        // A concurrent call that started the same attempt first.
        PayBolt11InvoiceError::Transaction(TransactionSubmitError::OperationAlreadyExists(
            OperationAlreadyExistsError {
                operation_id: OperationId([3; 32]),
            },
        )),
    ] {
        let err = map(already_running);
        assert_eq!(err.code, ErrorCode::QuoteExpired);
        match err.detail() {
            Some(crate::ErrorDetails::QuoteExpired {
                already_executed, ..
            }) => assert!(already_executed),
            other => panic!("expected QuoteExpired details, got {other:?}"),
        }
    }

    let expired = map(PayBolt11InvoiceError::InvoiceExpired);
    assert_eq!(expired.code, ErrorCode::QuoteExpired);
    match expired.detail() {
        Some(crate::ErrorDetails::QuoteExpired {
            already_executed, ..
        }) => assert!(!already_executed),
        other => panic!("expected QuoteExpired details, got {other:?}"),
    }

    assert_eq!(
        map(PayBolt11InvoiceError::NoLnGatewayAvailable).code,
        ErrorCode::QuoteChanged
    );
    assert_eq!(
        map(PayBolt11InvoiceError::MissingInvoiceAmount).code,
        ErrorCode::AmountlessInvoice
    );
    let wrong = map(PayBolt11InvoiceError::WrongCurrency {
        expected: Currency::Regtest,
        found: Currency::BitcoinTestnet,
    });
    assert_eq!(wrong.code, ErrorCode::NetworkMismatch);
    assert!(matches!(
        wrong.detail(),
        Some(crate::ErrorDetails::NetworkMismatch { .. })
    ));
    assert_eq!(
        map(PayBolt11InvoiceError::TimelockDeltaTooLarge { found: 9, max: 8 }).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map(PayBolt11InvoiceError::NoConsensusBlockCount).code,
        ErrorCode::FederationUnreachable
    );
    assert_eq!(
        map(PayBolt11InvoiceError::from(no_answer())).code,
        ErrorCode::FederationUnreachable
    );
    assert_eq!(
        map(PayBolt11InvoiceError::Database(
            DatabaseError::WriteConflict
        ))
        .code,
        ErrorCode::Storage
    );
}

#[test]
fn a_payment_the_mint_cannot_fund_reports_the_quoted_total_and_the_balance() {
    use fedimint_client_module::error::InsufficientBalanceError;

    // What the mint reports after setting notes aside to consolidate: what was left to
    // fund and what the remaining notes covered, neither of them the payment or the balance.
    let short = PayBolt11InvoiceError::Transaction(TransactionSubmitError::InsufficientFunds(
        InsufficientBalanceError {
            requested_amount: fedimint_core::Amount::from_msats(34_464),
            total_amount: fedimint_core::Amount::from_msats(34_112),
        },
    ));
    let quote = a_quote();
    let balance = Amount::from_msats(99_648);

    let err = pay_error(&short, &quote, Network::Regtest, Some(balance));
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    match err.detail() {
        Some(crate::ErrorDetails::InsufficientBalance {
            required,
            available,
        }) => {
            assert_eq!(*required, quote.plan.total);
            assert_eq!(*available, balance);
        }
        other => panic!("expected InsufficientBalance, got {other:?}"),
    }

    // A balance that could not be read leaves the refusal without figures.
    let err = pay_error(&short, &quote, Network::Regtest, None);
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    assert!(err.detail().is_none(), "{:?}", err.detail());
}

#[test]
fn any_other_payment_failure_keeps_its_whole_cause_chain() {
    let err = pay_error(
        &PayBolt11InvoiceError::Transaction(TransactionSubmitError::TransactionTooLarge {
            size: 9,
            max: 8,
        }),
        &a_quote(),
        Network::Regtest,
        None,
    );
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(
        err.message
            .contains("The payment transaction could not be submitted")
            && err.message.contains("The transaction is 9 bytes"),
        "{}",
        err.message
    );
}

#[test]
fn gateway_selection_failures_are_gateway_problems() {
    for refusal in [
        GatewaySelectionError::NoGatewaysRegistered,
        GatewaySelectionError::NoneReachable,
        GatewaySelectionError::Offline {
            gateway_id: GATEWAY_ID.parse().expect("a key"),
        },
    ] {
        assert_eq!(selection_error(refusal).code, ErrorCode::GatewayUnavailable);
    }
    // The federation not answering with its gateway list is not a gateway's doing.
    assert_eq!(
        selection_error(GatewaySelectionError::from(no_answer())).code,
        ErrorCode::FederationUnreachable
    );
}

#[test]
fn a_rejected_offer_is_reported_with_its_reason() {
    let err = invoice_error(&CreateBolt11InvoiceError::OfferRejected {
        reason: "the offer was rejected".to_owned(),
    });
    // The federation answered, so this is not it being unreachable.
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(
        err.message.contains("the offer was rejected"),
        "{}",
        err.message
    );
}

#[test]
fn a_pay_log_entry_backfills_a_send_record() {
    let meta = serde_json::json!({
        "variant": {
            "pay": {
                "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                "invoice": REGTEST_INVOICE,
                "fee": 1000,
                "change": [],
                "is_internal_payment": false,
                "contract_id": "11".repeat(32),
                "gateway_id": GATEWAY_ID,
            }
        },
        "extra_meta": null,
    });
    let claimed = backfill(&meta, 1_700_000_000_000).expect("claimed");
    assert_eq!(claimed.kind, crate::operation::kinds::LN_SEND);
    assert_eq!(claimed.phase, None);
    let details = wire::decode_send_details(&claimed.details).expect("decodes");
    assert_eq!(details.invoice_amount, Amount::from_msats(100_000));
    assert_eq!(details.fee, Amount::from_msats(1_000));
    assert_eq!(details.total, Amount::from_msats(101_000));
    assert_eq!(details.route, gateway_route());
    assert_eq!(details.created_at.epoch_millis(), 1_700_000_000_000);
}

#[test]
fn a_receive_log_entry_backfills_a_receive_record() {
    let meta = serde_json::json!({
        "variant": {
            "receive": {
                "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                "invoice": REGTEST_INVOICE,
                "gateway_id": GATEWAY_ID,
            }
        },
        "extra_meta": null,
    });
    let claimed = backfill(&meta, 7).expect("claimed");
    assert_eq!(claimed.kind, crate::operation::kinds::LN_RECEIVE);
    let details = wire::decode_receive_details(&claimed.details).expect("decodes");
    assert_eq!(details.invoice_amount, Amount::from_msats(100_000));
    assert_eq!(details.requested_amount, Amount::from_msats(100_000));
    // The fee is not in the log entry; a rebuilt record reports none.
    assert_eq!(details.fee, Amount::from_msats(0));
    assert_eq!(details.net_credit, Amount::from_msats(100_000));
    assert_eq!(details.gateway_id, Some(GATEWAY_ID.parse().expect("id")));
}

#[test]
fn a_pay_log_entry_with_an_sdk_copy_uses_the_copys_fee_and_total() {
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
    let meta = serde_json::json!({
        "variant": {
            "pay": {
                "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                "invoice": REGTEST_INVOICE,
                "fee": 1000,
                "change": [],
                "is_internal_payment": false,
                "contract_id": "11".repeat(32),
                "gateway_id": GATEWAY_ID,
            }
        },
        "extra_meta": custom_meta(&copy).expect("encode"),
    });
    let claimed = backfill(&meta, 1_700_000_000_000).expect("claimed");
    let details = wire::decode_send_details(&claimed.details).expect("decodes");
    // The copy's figures, not the gateway-fee-only estimate (1_000 / 101_000) the log entry
    // alone would give.
    assert_eq!(details.fee, Amount::from_msats(1_500));
    assert_eq!(details.total, Amount::from_msats(101_500));
    // Upstream settled through a gateway, matching the copy's route: upstream's own id,
    // read regardless of what the copy says.
    assert_eq!(details.route, gateway_route());
    // The record's own creation time, not the copy's.
    assert_eq!(details.created_at.epoch_millis(), 1_700_000_000_000);
}

#[test]
fn a_pay_log_entry_with_a_copy_naming_a_different_invoice_falls_back_to_the_estimate() {
    // Not a real invoice: `backfill` only ever string-compares the copy's `invoice` field
    // against upstream's, it never parses it, so any value that differs from `REGTEST_INVOICE`
    // exercises the mismatch.
    let copy = wire::LnSendDetailsWire {
        invoice: "not the invoice this entry names".to_owned(),
        invoice_amount_msats: 100_000,
        fee_msats: 1_500,
        total_msats: 101_500,
        route: wire::RouteWire::Gateway {
            gateway_id: GATEWAY_ID.to_owned(),
        },
        created_at: 1_650_000_000_000,
        gateway_fee_msats: None,
    };
    let meta = serde_json::json!({
        "variant": {
            "pay": {
                "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                "invoice": REGTEST_INVOICE,
                "fee": 1000,
                "change": [],
                "is_internal_payment": false,
                "contract_id": "11".repeat(32),
                "gateway_id": GATEWAY_ID,
            }
        },
        "extra_meta": custom_meta(&copy).expect("encode"),
    });
    let claimed = backfill(&meta, 1_700_000_000_000).expect("claimed");
    let details = wire::decode_send_details(&claimed.details).expect("decodes");
    // A copy naming a different invoice cannot be this entry's: something other than this
    // SDK put it there, so the gateway-fee-only estimate is used instead.
    assert_eq!(details.fee, Amount::from_msats(1_000));
    assert_eq!(details.total, Amount::from_msats(101_000));
}

#[test]
fn a_gateway_quoted_pay_settled_internally_backs_the_gateway_fee_out_of_the_copy() {
    let copy = wire::LnSendDetailsWire {
        invoice: REGTEST_INVOICE.to_owned(),
        invoice_amount_msats: 100_000,
        fee_msats: 1_500,
        total_msats: 101_500,
        route: wire::RouteWire::Gateway {
            gateway_id: GATEWAY_ID.to_owned(),
        },
        created_at: 1_650_000_000_000,
        gateway_fee_msats: Some(500),
    };
    let meta = serde_json::json!({
        "variant": {
            "pay": {
                "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                "invoice": REGTEST_INVOICE,
                "fee": 1000,
                "change": [],
                "is_internal_payment": true,
                "contract_id": "11".repeat(32),
                "gateway_id": null,
            }
        },
        "extra_meta": custom_meta(&copy).expect("encode"),
    });
    let claimed = backfill(&meta, 1_700_000_000_000).expect("claimed");
    let details = wire::decode_send_details(&claimed.details).expect("decodes");
    // Upstream settled internally, not through the gateway the copy was quoted through: the
    // route is upstream's, and the copy's fee/total are corrected by backing the quoted
    // gateway share out of them, the same way the live send path does for this case.
    assert_eq!(details.route, LightningRoute::Internal);
    assert_eq!(details.fee, Amount::from_msats(1_000));
    assert_eq!(details.total, Amount::from_msats(101_000));
}

#[test]
fn an_older_copy_without_the_gateway_fee_keeps_its_figures_when_settled_internally() {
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
    let meta = serde_json::json!({
        "variant": {
            "pay": {
                "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                "invoice": REGTEST_INVOICE,
                "fee": 1000,
                "change": [],
                "is_internal_payment": true,
                "contract_id": "11".repeat(32),
                "gateway_id": null,
            }
        },
        "extra_meta": custom_meta(&copy).expect("encode"),
    });
    let claimed = backfill(&meta, 1_700_000_000_000).expect("claimed");
    let details = wire::decode_send_details(&claimed.details).expect("decodes");
    // Nothing to back the gateway share out of: an older build's copy is kept as written,
    // an upper bound on what was actually debited, exactly as the live send path's own
    // comment describes for this residual case.
    assert_eq!(details.route, LightningRoute::Internal);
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
    let meta = serde_json::json!({
        "variant": {
            "receive": {
                "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                "invoice": REGTEST_INVOICE,
                "gateway_id": GATEWAY_ID,
            }
        },
        "extra_meta": custom_meta(&copy).expect("encode"),
    });
    let claimed = backfill(&meta, 1_700_000_000_000).expect("claimed");
    let details = wire::decode_receive_details(&claimed.details).expect("decodes");
    // The copy's figures, not the "no fee known" estimate (0 / 100_000) the log entry alone
    // would give.
    assert_eq!(details.fee, Amount::from_msats(750));
    assert_eq!(details.net_credit, Amount::from_msats(99_250));
    assert_eq!(details.description, "coffee");
    // The copy's own creation time, known before the invoice call and carried through.
    assert_eq!(details.created_at.epoch_millis(), 1_650_000_000_000);
    // The invoice and gateway id still come from upstream's own meta, not the copy's
    // placeholder.
    assert_eq!(details.invoice.to_string(), REGTEST_INVOICE);
    assert_eq!(details.gateway_id, Some(GATEWAY_ID.parse().expect("id")));
}

#[test]
fn other_v1_log_entries_are_not_claimed() {
    let meta = serde_json::json!({
        "variant": { "claim": { "out_points": [] } },
        "extra_meta": null,
    });
    assert!(backfill(&meta, 0).is_none());
    assert!(backfill(&serde_json::Value::Null, 0).is_none());
}

/// Writes a v1 log entry the way the module itself does, dated at `created_at`.
async fn write_ln_log_entry(
    db: &fedimint_core::db::Database,
    id: OperationId,
    meta: serde_json::Value,
    created_at: u64,
) {
    use fedimint_client::oplog::OperationLog;

    let mut dbtx = db.begin_transaction().await;
    OperationLog::new(db.clone())
        .add_operation_log_entry_dbtx_with_creation_time(
            &mut dbtx.to_ref_nc(),
            id,
            "ln",
            meta,
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_millis(created_at),
        )
        .await;
    dbtx.commit_tx().await;
}

fn reclaim_meta(original: OperationId) -> serde_json::Value {
    serde_json::json!({
        "variant": {
            "receive_reclaim": {
                "original_operation_id": original.fmt_full().to_string(),
                "invoice": REGTEST_INVOICE,
                "gateway_id": null,
            }
        },
        "extra_meta": null,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_reclaim_finds_a_retry_committed_after_the_receive() {
    let db = crate::db::in_memory_root();
    let original = OperationId([7u8; 32]);
    let reclaim = OperationId([8u8; 32]);
    let created_at = 1_700_000_000_000u64;
    write_ln_log_entry(&db, reclaim, reclaim_meta(original), created_at + 1_000).await;

    let found = existing_reclaim(&db, original, created_at)
        .await
        .expect("scan")
        .expect("the retry the crash lost is still found");
    assert_eq!(found, reclaim);
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_reclaim_ignores_an_entry_older_than_the_receive() {
    let db = crate::db::in_memory_root();
    let original = OperationId([7u8; 32]);
    let reclaim = OperationId([8u8; 32]);
    let created_at = 1_700_000_000_000u64;
    // Nothing older than the receive it retries can be its reclaim, so the walk stops here
    // rather than reporting this unrelated, earlier entry.
    write_ln_log_entry(&db, reclaim, reclaim_meta(original), created_at - 1_000).await;

    assert_eq!(
        existing_reclaim(&db, original, created_at)
            .await
            .expect("scan"),
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_reclaim_skips_entries_that_are_not_this_receives_retry() {
    let db = crate::db::in_memory_root();
    let original = OperationId([7u8; 32]);
    let other_original = OperationId([9u8; 32]);
    let created_at = 1_700_000_000_000u64;

    // A reclaim of a different receive: newer, but not a match.
    write_ln_log_entry(
        &db,
        OperationId([8u8; 32]),
        reclaim_meta(other_original),
        created_at + 1_000,
    )
    .await;
    // The receive entry itself, at its own creation time: a `Receive`, not a
    // `ReceiveReclaim`, so it is skipped rather than mistaken for the retry.
    write_ln_log_entry(
        &db,
        original,
        serde_json::json!({
            "variant": {
                "receive": {
                    "out_point": { "txid": "00".repeat(32), "out_idx": 0 },
                    "invoice": REGTEST_INVOICE,
                    "gateway_id": GATEWAY_ID,
                }
            },
            "extra_meta": null,
        }),
        created_at,
    )
    .await;

    assert_eq!(
        existing_reclaim(&db, original, created_at)
            .await
            .expect("scan"),
        None
    );
}
