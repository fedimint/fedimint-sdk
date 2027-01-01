use super::*;

/// A real out-of-band ecash token worth 1 satoshi. No part of this string
/// may appear in the `Debug` output of a record that carries it.
const TOKEN: &str = "AgEEKioqKgBVAf0D6AGl3T66ytG8SL2HGO7VqNodaPkTI77yhIrE-i5vju1xDzF4_UrvBHzCNOaxEnCG8zzECLOYGHgdlSFHU2DeayBfMyjkkKbZnV4lU6RVMgfIvQ==";

/// The notes the fixtures below carry: [`TOKEN`] where this build reads v1 notes, and an empty
/// mintv2 token where it does not.
fn fixture_notes() -> Notes {
    use fedimint_core::config::FederationId;
    use fedimint_mintv2_client::ECash;

    if cfg!(feature = "v1-modules") {
        TOKEN.parse().expect("a valid ecash token")
    } else {
        Notes::from_mintv2(ECash::new(FederationId::dummy(), vec![]))
    }
}

/// A send whose request is rounded up: 750 msat requested, satisfied by 1000 msat of
/// notes (the fixture token's real value, since a mint issues fixed denominations),
/// with a fee on top.
fn send_details() -> EcashSendDetails {
    EcashSendDetails {
        notes: fixture_notes(),
        requested_amount: Amount::from_msats(750),
        notes_value: Amount::from_msats(1_000),
        fee: Amount::from_msats(50),
        total_debited: Amount::from_msats(1_050),
        reclaim_at: Timestamp::from_epoch_millis(1_700_086_400_000),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

fn receive_details() -> EcashReceiveDetails {
    EcashReceiveDetails {
        notes: Some(fixture_notes()),
        notes_value: Amount::from_msats(1_000),
        fee: Amount::from_msats(36),
        net_credit: Amount::from_msats(964),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    }
}

/// Generic over the pattern rather than over one kind, like the probe in
/// [`crate::operation`]'s tests: this compiles only if the state type
/// names its record and that record satisfies every bound
/// [`crate::OperationDetails`] imposes.
fn round_trip_details<S: crate::operation::DetailedOperationState>(
    details: S::Details,
) -> S::Details {
    details
}

#[test]
fn ecash_send_state_names_its_details_record() {
    let details = send_details();
    assert_eq!(
        round_trip_details::<EcashSendState>(details.clone()),
        details
    );
}

#[test]
fn ecash_receive_state_names_its_details_record() {
    let details = receive_details();
    assert_eq!(
        round_trip_details::<EcashReceiveState>(details.clone()),
        details
    );
}

#[test]
fn ecash_send_details_total_debited_is_notes_value_plus_fee() {
    let details = send_details();
    assert_eq!(
        details.notes_value.checked_add(details.fee),
        Some(details.total_debited)
    );
}

#[test]
fn ecash_send_details_notes_value_is_never_below_the_requested_amount() {
    let details = send_details();
    assert!(details.notes_value >= details.requested_amount);
    // The whole reason `Ecash::quote` exists: the two genuinely differ,
    // and the difference is debited from the sender.
    assert_ne!(details.notes_value, details.requested_amount);
    assert!(details.total_debited > details.requested_amount);
}

#[test]
fn ecash_receive_details_net_credit_is_notes_value_minus_fee() {
    let details = receive_details();
    assert_eq!(
        details.notes_value.checked_sub(details.fee),
        Some(details.net_credit)
    );
    // A receive nets down where a send totals up: the fee comes out of
    // the notes rather than being charged on top of them.
    assert!(details.net_credit < details.notes_value);
}

#[test]
fn ecash_send_details_debug_redacts_the_notes_but_keeps_the_numbers() {
    let rendered = format!("{:?}", send_details());
    let notes = fixture_notes().to_string();
    assert!(!rendered.contains(&notes), "{rendered}");
    assert!(rendered.contains("Notes(<redacted>)"), "{rendered}");
    // A details record exists to be rendered and logged, so everything
    // that is not the bearer token has to survive `Debug`.
    assert!(rendered.contains("1000"), "{rendered}");
    assert!(rendered.contains("1050"), "{rendered}");
}

#[test]
fn ecash_receive_details_debug_redacts_the_notes_but_keeps_the_numbers() {
    let rendered = format!("{:?}", receive_details());
    let notes = fixture_notes().to_string();
    assert!(!rendered.contains(&notes), "{rendered}");
    assert!(rendered.contains("Notes(<redacted>)"), "{rendered}");
    assert!(rendered.contains("964"), "{rendered}");
}

#[test]
fn ecash_send_state_created_is_not_final() {
    assert!(!EcashSendState::Created.is_final());
}

#[test]
fn ecash_send_state_cancel_requested_is_not_final() {
    assert!(!EcashSendState::CancelRequested.is_final());
}

#[test]
fn ecash_send_state_canceled_is_final() {
    assert!(EcashSendState::Canceled.is_final());
}

#[test]
fn ecash_send_state_redeemed_is_final() {
    assert!(EcashSendState::Redeemed.is_final());
}

#[test]
fn ecash_receive_state_created_is_not_final() {
    assert!(!EcashReceiveState::Created.is_final());
}

#[test]
fn ecash_receive_state_issuing_is_not_final() {
    assert!(!EcashReceiveState::Issuing.is_final());
}

#[test]
fn ecash_receive_state_done_is_final() {
    assert!(EcashReceiveState::Done.is_final());
}

#[test]
fn ecash_receive_state_failed_is_final() {
    assert!(
        EcashReceiveState::Failed {
            reason: String::new(),
        }
        .is_final()
    );
}

#[test]
fn send_details_wire_round_trip() {
    let details = send_details();
    let wire = EcashSendDetailsWire::from(&details);
    let serialized = serde_json::to_string(&wire).expect("serializes to json");
    let deserialized: EcashSendDetailsWire =
        serde_json::from_str(&serialized).expect("deserializes from json");
    let round_tripped =
        EcashSendDetails::try_from(deserialized).expect("converts to EcashSendDetails");
    assert_eq!(details, round_tripped);
}

#[test]
fn receive_details_wire_round_trip() {
    let details = receive_details();
    let wire = EcashReceiveDetailsWire::from(&details);
    let serialized = serde_json::to_string(&wire).expect("serializes to json");
    let deserialized: EcashReceiveDetailsWire =
        serde_json::from_str(&serialized).expect("deserializes from json");
    let round_tripped =
        EcashReceiveDetails::try_from(deserialized).expect("converts to EcashReceiveDetails");
    assert_eq!(details, round_tripped);
}

#[test]
fn ecash_quote_accessors() {
    let upstream_id = fedimint_core::config::FederationId::dummy();
    let expected_fed_id = crate::FederationId::from_upstream(upstream_id);
    let quote = EcashQuote::new(EcashQuoteInner {
        requested_amount: Amount::from_msats(750),
        notes_value: Amount::from_msats(1_000),
        fee: Amount::from_msats(50),
        total: Amount::from_msats(1_050),
        expires_at: Timestamp::from_epoch_millis(1_700_000_060_000),
        balance_snapshot_msats: 100_000,
        federation_id: upstream_id,
        module_id: 0,
    });
    assert_eq!(quote.requested_amount(), Amount::from_msats(750));
    assert_eq!(quote.notes_value(), Amount::from_msats(1_000));
    assert_eq!(quote.fee(), Amount::from_msats(50));
    assert_eq!(quote.total(), Amount::from_msats(1_050));
    assert_eq!(quote.federation_id(), expected_fed_id);
    assert_eq!(
        quote.expires_at(),
        Timestamp::from_epoch_millis(1_700_000_060_000)
    );
}

#[cfg(feature = "v1-modules")]
#[test]
fn map_send_state_correctly_maps_all_upstream_variants() {
    use fedimint_mint_client::SpendOOBState;

    assert_eq!(
        map_send_state(SpendOOBState::Created, false),
        EcashSendState::Created
    );
    assert_eq!(
        map_send_state(SpendOOBState::Created, true),
        EcashSendState::CancelRequested
    );
    assert_eq!(
        map_send_state(SpendOOBState::UserCanceledProcessing, false),
        EcashSendState::CancelRequested
    );
    assert_eq!(
        map_send_state(SpendOOBState::UserCanceledSuccess, false),
        EcashSendState::Canceled
    );
    assert_eq!(
        map_send_state(SpendOOBState::Refunded, false),
        EcashSendState::Canceled
    );
    assert_eq!(
        map_send_state(SpendOOBState::UserCanceledFailure, false),
        EcashSendState::Redeemed
    );
    assert_eq!(
        map_send_state(SpendOOBState::Success, false),
        EcashSendState::Redeemed
    );
}

#[cfg(feature = "v1-modules")]
#[test]
fn map_receive_state_correctly_maps_all_upstream_variants() {
    use fedimint_mint_client::ReissueExternalNotesState;

    assert_eq!(
        map_receive_state(ReissueExternalNotesState::Created),
        EcashReceiveState::Created
    );
    assert_eq!(
        map_receive_state(ReissueExternalNotesState::Issuing),
        EcashReceiveState::Issuing
    );
    assert_eq!(
        map_receive_state(ReissueExternalNotesState::Done),
        EcashReceiveState::Done
    );
    assert_eq!(
        map_receive_state(ReissueExternalNotesState::Failed("expired".to_string())),
        EcashReceiveState::Failed {
            reason: "expired".to_string()
        }
    );
}

#[test]
fn receive_state_failed_round_trips_its_reason_exactly_through_persisted_encoding() {
    // The reason a driver's `current()` reconstructs from `record.final_state`
    // after a restart must be the original text, not a re-wrapped rendering of
    // it: the persisted encoding is not `Debug`.
    let original = EcashReceiveState::Failed {
        reason: "notes already spent".to_string(),
    };
    let driver = EcashReceiveDriver;
    let encoded = driver.encode_state(&original).expect("encodes");
    assert_eq!(encoded, "Failed:notes already spent");
    assert_eq!(parse_receive_state(&encoded), Some(original));
}

#[test]
fn receive_state_failed_round_trips_even_when_the_reason_itself_looks_like_a_state() {
    // A reason string is arbitrary text and may itself contain something that
    // looks like this encoding, e.g. a diagnostic that quotes another state.
    // The `Failed:` prefix marks where the fixed part of the encoding ends; the
    // reason is exactly everything after it, however it is spelled.
    let original = EcashReceiveState::Failed {
        reason: "Failed:Created:whatever the guardian said".to_string(),
    };
    let driver = EcashReceiveDriver;
    let encoded = driver.encode_state(&original).expect("encodes");
    assert_eq!(parse_receive_state(&encoded), Some(original));
}

#[test]
fn receive_details_wire_with_no_notes_decodes_to_none_not_a_fabricated_token() {
    // What `EcashBackfiller` persists for a `Reissuance` log entry, which does
    // not retain the original notes: absence stays absence, never a stand-in
    // bearer token, fabricated or otherwise.
    let wire = EcashReceiveDetailsWire {
        notes: None,
        notes_value_msats: 1_000,
        fee_msats: 36,
        net_credit_msats: 964,
        created_at_epoch_ms: 1_700_000_000_000,
    };
    let details = EcashReceiveDetails::try_from(wire).expect("decodes without notes");
    assert_eq!(details.notes, None);
    assert_eq!(details.notes_value, Amount::from_msats(1_000));
}

#[test]
fn receive_details_wire_with_present_notes_still_validates_them() {
    // `Some` is not a licence to skip validation: malformed notes are rejected
    // exactly as they would be anywhere else notes are parsed.
    let wire = EcashReceiveDetailsWire {
        notes: Some("not a token".to_string()),
        notes_value_msats: 1_000,
        fee_msats: 36,
        net_credit_msats: 964,
        created_at_epoch_ms: 1_700_000_000_000,
    };
    let error = EcashReceiveDetails::try_from(wire).expect_err("malformed notes are rejected");
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn send_driver_decodes_what_it_encodes() {
    let driver = EcashSendDriver;
    for state in [
        EcashSendState::Created,
        EcashSendState::CancelRequested,
        EcashSendState::Canceled,
        EcashSendState::Redeemed,
    ] {
        let encoded = driver.encode_state(&state).expect("encodes");
        let decoded = driver.decode_state(&encoded).expect("decodes");
        assert_eq!(decoded, state);
    }

    let err = driver
        .decode_state("UnknownState")
        .expect_err("unknown state rejected");
    assert_eq!(err.code, ErrorCode::Internal);
}

#[test]
fn receive_driver_decodes_what_it_encodes() {
    let driver = EcashReceiveDriver;
    for state in [
        EcashReceiveState::Created,
        EcashReceiveState::Issuing,
        EcashReceiveState::Done,
        EcashReceiveState::Failed {
            reason: "signature failed".to_string(),
        },
    ] {
        let encoded = driver.encode_state(&state).expect("encodes");
        let decoded = driver.decode_state(&encoded).expect("decodes");
        assert_eq!(decoded, state);
    }

    let err = driver
        .decode_state("UnknownState")
        .expect_err("unknown state rejected");
    assert_eq!(err.code, ErrorCode::Internal);
}

#[tokio::test(flavor = "multi_thread")]
async fn late_subscriber_sees_settled_send_state() {
    use futures::StreamExt as _;
    use futures::stream;

    let stream: BoxStream<'static, Result<EcashSendState>> = Box::pin(
        stream::iter([
            Ok(EcashSendState::Created),
            Ok(EcashSendState::CancelRequested),
        ])
        .chain(stream::pending()),
    );
    let mut settled_stream = settled(until_final(stream));

    let first = settled_stream.next().await;
    assert_eq!(
        first.expect("stream ended").expect("stream errored"),
        EcashSendState::CancelRequested
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mintv2_receive_subscription_reaches_for_the_client_only_when_it_waits() {
    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]);
    // Detached: there is no SDK behind its `Weak`, so anything this stream reaches for is
    // reported rather than found, which is what makes the reaching itself observable.
    let federation = crate::federation::FederationInner::detached(db, true);
    let mut updates = mintv2_receive_subscription(
        &federation,
        fedimint_core::core::OperationId([7u8; 32]),
        true,
    );

    // Handed out without the federation being touched: this is the update an application
    // reads before it stops asking, and the whole stream after it is still unpolled, still
    // holding nothing a close needs.
    assert_eq!(
        updates
            .next()
            .await
            .expect("an update")
            .expect("not an error"),
        EcashReceiveState::Issuing
    );

    // The client is reached for only now, when the wait actually starts.
    let err = updates
        .next()
        .await
        .expect("the wait reports")
        .expect_err("a detached federation has no client to wait on");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn late_subscriber_sees_settled_receive_state() {
    use futures::StreamExt as _;
    use futures::stream;

    let stream: BoxStream<'static, Result<EcashReceiveState>> = Box::pin(
        stream::iter([
            Ok(EcashReceiveState::Created),
            Ok(EcashReceiveState::Issuing),
        ])
        .chain(stream::pending()),
    );
    let mut settled_stream = settled(until_final(stream));

    let first = settled_stream.next().await;
    assert_eq!(
        first.expect("stream ended").expect("stream errored"),
        EcashReceiveState::Issuing
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn settled_until_final_ends_on_terminal_state() {
    use futures::StreamExt as _;
    use futures::stream;

    // Send: Redeemed is final
    let stream: BoxStream<'static, Result<EcashSendState>> = Box::pin(
        stream::iter([Ok(EcashSendState::Created), Ok(EcashSendState::Redeemed)])
            .chain(stream::pending()),
    );
    let mut settled_stream = settled(until_final(stream));
    let first = settled_stream.next().await;
    assert_eq!(
        first.expect("stream ended").expect("stream errored"),
        EcashSendState::Redeemed
    );
    assert!(settled_stream.next().await.is_none());

    // Receive: Done is final
    let stream: BoxStream<'static, Result<EcashReceiveState>> = Box::pin(
        stream::iter([Ok(EcashReceiveState::Created), Ok(EcashReceiveState::Done)])
            .chain(stream::pending()),
    );
    let mut settled_stream = settled(until_final(stream));
    let first = settled_stream.next().await;
    assert_eq!(
        first.expect("stream ended").expect("stream errored"),
        EcashReceiveState::Done
    );
    assert!(settled_stream.next().await.is_none());
}

#[tokio::test]
async fn mintv2_send_driver_attempts_reclaim_past_the_deadline() {
    use futures::StreamExt as _;

    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]);
    let federation = crate::federation::FederationInner::detached(db, true);
    let id = fedimint_core::core::OperationId([5u8; 32]);
    let driver = EcashSendDriver;

    let not_yet_due = EcashSendDetailsWire {
        notes: String::new(),
        requested_amount_msats: 1_000,
        notes_value_msats: 1_000,
        fee_msats: 0,
        total_debited_msats: 1_000,
        reclaim_at_epoch_ms: u64::MAX,
        created_at_epoch_ms: 1_700_000_000_000,
    };
    let mut record = crate::db::OperationRecord {
        schema_version: 1,
        kind: crate::operation::kinds::ECASH_SEND.to_owned(),
        module: "mintv2".to_owned(),
        created_at: 1_700_000_000_000,
        details: serde_json::to_string(&not_yet_due).expect("encode"),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };

    // The subscription reads the record back out of storage on every tick, so it has to
    // actually be there.
    async fn persist(
        federation: &crate::federation::FederationInner,
        id: fedimint_core::core::OperationId,
        record: &crate::db::OperationRecord,
    ) {
        use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

        let db = federation.db();
        let mut dbtx = db.begin_transaction().await;
        dbtx.insert_entry(&crate::db::OperationRecordKey(id), record)
            .await;
        dbtx.commit_tx().await;
    }
    persist(&federation, id, &record).await;

    // Before the reclaim deadline, with no cancellation asked for, `Created` needs no
    // client at all: it is the only honest answer at this point, not a guess.
    let state = driver
        .current(&federation, id, &record)
        .await
        .expect("current");
    assert_eq!(state, EcashSendState::Created);

    // ... and the subscription must *stay open* on it. Ending here is what made the
    // operation engine resubscribe, see the same single item, and give up with `Internal`,
    // so `await_final` could never wait out the reclaim deadline.
    let mut stream = driver
        .subscribe(&federation, id, &record)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.unwrap().unwrap(),
        EcashSendState::Created
    );
    assert!(
        fedimint_core::runtime::timeout(core::time::Duration::from_millis(100), stream.next())
            .await
            .is_err(),
        "the subscription must stay parked, not end, while the send is still outstanding",
    );
    drop(stream);

    // Past the deadline, the driver must actually resolve the outcome by attempting the
    // reclaim upstream, never fall back to replaying `Created` forever. A detached
    // federation has no client to attempt it with, so this surfaces as an error rather than
    // a fabricated state — and in particular never as a final one, which would bury the
    // notes behind a `final_state` nothing retries.
    let mut past_due = record.clone();
    past_due.details = serde_json::to_string(&EcashSendDetailsWire {
        reclaim_at_epoch_ms: 0,
        ..not_yet_due.clone()
    })
    .expect("encode");
    persist(&federation, id, &past_due).await;
    let err = driver
        .current(&federation, id, &past_due)
        .await
        .expect_err("no client to attempt the reclaim with");
    assert_eq!(err.code, ErrorCode::FederationClosed);

    // The stream reports that same failure to observe as a stream error rather than
    // inventing a state for it.
    let mut stream = driver
        .subscribe(&federation, id, &past_due)
        .await
        .expect("subscribe");
    let err = stream
        .next()
        .await
        .expect("an item")
        .expect_err("no client to attempt the reclaim with");
    assert_eq!(err.code, ErrorCode::FederationClosed);
    drop(stream);

    // An explicit cancellation request demands a real answer too, even before the deadline:
    // it must not keep replaying `CancelRequested` without ever trying to act on it.
    record.cancel_requested_at = Some(1_700_000_001_000);
    persist(&federation, id, &record).await;
    let err = driver
        .current(&federation, id, &record)
        .await
        .expect_err("no client to attempt the reclaim with");
    assert_eq!(err.code, ErrorCode::FederationClosed);

    // A cancellation that arrives *after* the subscription was established is picked up by
    // the poll, which is the case a live subscriber could never see before: the record write
    // does not wake the stream, so it has to look.
    let mut waiting = record.clone();
    waiting.cancel_requested_at = None;
    persist(&federation, id, &waiting).await;
    let mut stream = driver
        .subscribe(&federation, id, &waiting)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.unwrap().unwrap(),
        EcashSendState::Created
    );
    persist(&federation, id, &record).await;
    let next = fedimint_core::runtime::timeout(
        MINTV2_CANCEL_POLL * 40 + core::time::Duration::from_secs(2),
        stream.next(),
    )
    .await
    .expect("the poll must notice a cancellation recorded mid-subscription")
    .expect("an item");
    assert_eq!(next.expect("a state"), EcashSendState::CancelRequested);
    drop(stream);

    // A persisted final state still short-circuits before any of this, client or no client.
    record.final_state = Some("Redeemed".to_string());
    let state = driver
        .current(&federation, id, &record)
        .await
        .expect("current");
    assert_eq!(state, EcashSendState::Redeemed);
    let mut stream = driver
        .subscribe(&federation, id, &record)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.unwrap().unwrap(),
        EcashSendState::Redeemed
    );
    assert!(stream.next().await.is_none());
}

/// `(denomination msats, count)` pairs, as `get_count_by_denomination` reports them.
fn held(pairs: &[(u64, u64)]) -> Vec<(fedimint_core::Amount, u64)> {
    pairs
        .iter()
        .map(|(msats, count)| (fedimint_core::Amount::from_msats(*msats), *count))
        .collect()
}

fn can_select(pairs: &[(u64, u64)], target_msats: u64) -> bool {
    mintv2_can_select_exact(held(pairs), fedimint_core::Amount::from_msats(target_msats))
}

#[test]
fn mintv2_exact_selection_accepts_a_wallet_that_already_holds_the_amount() {
    // One note of exactly the right size, and several summing to it.
    assert!(can_select(&[(512, 1)], 512));
    assert!(can_select(&[(512, 4)], 2_048));
    assert!(can_select(&[(1_024, 1), (512, 1)], 1_536));
}

#[test]
fn mintv2_exact_selection_refuses_a_wallet_that_would_have_to_make_change() {
    // The classic fall-through: plenty of value, wrong shape. Upstream's `send` would
    // silently reissue here, paying a fee the quote never named, which is exactly what
    // this check exists to stop.
    assert!(!can_select(&[(4_096, 1)], 512));
    // Enough total, but no subset sums exactly.
    assert!(!can_select(&[(1_024, 2)], 1_536));
    // Nothing held at all.
    assert!(!can_select(&[], 512));
}

#[test]
fn mintv2_exact_selection_skips_denominations_too_large_for_the_remainder() {
    // Greedy, largest first: the 4_096 is passed over as soon as it does not fit what is
    // left, rather than aborting the search. Both orderings of the same wallet must agree,
    // since `get_count_by_denomination`'s iteration order is not this crate's to rely on.
    assert!(can_select(&[(4_096, 1), (512, 2)], 1_024));
    assert!(can_select(&[(512, 2), (4_096, 1)], 1_024));
    assert!(can_select(&[(512, 1), (4_096, 1), (1_024, 1)], 5_632));
}

#[test]
fn mintv2_exact_selection_stops_once_the_target_is_met() {
    // Holding far more than the target must not make an exact selection fail.
    assert!(can_select(&[(512, 100)], 512));
    assert!(can_select(&[(512, 100)], 51_200));
}

#[test]
fn mintv2_send_error_mapping() {
    assert_eq!(
        map_mintv2_send_error(fedimint_mintv2_client::SendECashError::Offline).code,
        ErrorCode::FederationUnreachable
    );
    assert_eq!(
        map_mintv2_send_error(fedimint_mintv2_client::SendECashError::InsufficientBalance).code,
        ErrorCode::InsufficientBalance
    );
    assert_eq!(
        map_mintv2_send_error(fedimint_mintv2_client::SendECashError::Failure).code,
        ErrorCode::Internal
    );
}

#[test]
fn mintv2_receive_error_mapping() {
    assert_eq!(
        map_mintv2_receive_error(fedimint_mintv2_client::ReceiveECashError::WrongFederation).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_mintv2_receive_error(
            fedimint_mintv2_client::ReceiveECashError::UneconomicalDenomination
        )
        .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_mintv2_receive_error(fedimint_mintv2_client::ReceiveECashError::AlreadyReceived).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_mintv2_receive_error(fedimint_mintv2_client::ReceiveECashError::InsufficientFunds).code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn mintv2_failed_submission_mapping() {
    use fedimint_client_module::error::ClientModuleError;
    use fedimint_core::db::DatabaseError;
    use fedimint_mintv2_client::{ReceiveECashError, SendECashError};

    let unrelated =
        || TransactionSubmitError::PrimaryModule(ClientModuleError::other("the module broke"));

    let error = map_mintv2_send_error(SendECashError::Failed(unrelated()));
    assert_eq!(error.code, ErrorCode::Internal);
    // The cause behind the outer message is part of what the caller reads.
    assert!(
        error.message.contains("the module broke"),
        "{}",
        error.message
    );

    let error = map_mintv2_receive_error(ReceiveECashError::Failed(unrelated()));
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(
        error.message.contains("the module broke"),
        "{}",
        error.message
    );

    let storage = || TransactionSubmitError::Database(DatabaseError::WriteConflict);
    assert_eq!(
        map_mintv2_send_error(SendECashError::Failed(storage())).code,
        ErrorCode::Storage
    );
    assert_eq!(
        map_mintv2_receive_error(ReceiveECashError::Failed(storage())).code,
        ErrorCode::Storage
    );
}

#[test]
fn send_fee_quote_shortfall_carries_none_of_the_mints_amounts() {
    use fedimint_client_module::error::{ClientModuleError, InsufficientBalanceError};

    // What a v1 mint reports after setting notes aside to consolidate: what was left to
    // fund and what the remaining notes covered, neither of them the send or the balance.
    let error = map_send_fee_quote_error(TransactionSubmitError::InsufficientFunds(
        InsufficientBalanceError {
            requested_amount: fedimint_core::Amount::from_msats(524_640),
            total_amount: fedimint_core::Amount::from_msats(524_288),
        },
    ));
    assert_eq!(error.code, ErrorCode::InsufficientBalance);
    assert_eq!(error.detail(), None);
    assert!(
        !error.message.contains("524"),
        "the mint's remainder is not the send's cost: {}",
        error.message
    );

    // A primary module failure that merely mentions a balance is not a shortfall.
    let error = map_send_fee_quote_error(TransactionSubmitError::PrimaryModule(
        ClientModuleError::other("could not read the balance"),
    ));
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(
        error.message.contains("could not read the balance"),
        "{}",
        error.message
    );
    assert_eq!(error.detail(), None);
}

#[cfg(feature = "v1-modules")]
#[test]
fn spend_error_mapping() {
    use fedimint_client_module::error::InsufficientBalanceError;
    use fedimint_core::db::DatabaseError;

    let moved =
        |source: SelectNotesError| map_spend_error(SpendOOBError::NoteSelection(source)).code;
    assert_eq!(
        moved(SelectNotesError::NoExactAmount {
            requested: fedimint_core::Amount::from_msats(2_000),
            selected: fedimint_core::Amount::from_msats(1_000),
        }),
        ErrorCode::QuoteChanged
    );
    assert_eq!(
        moved(SelectNotesError::InsufficientBalance(
            InsufficientBalanceError {
                requested_amount: fedimint_core::Amount::from_msats(2_000),
                total_amount: fedimint_core::Amount::from_msats(1_000),
            }
        )),
        ErrorCode::QuoteChanged
    );
    assert_eq!(
        moved(SelectNotesError::Custom("a selector failed".into())),
        ErrorCode::Internal
    );
    assert_eq!(
        map_spend_error(SpendOOBError::Database(DatabaseError::WriteConflict)).code,
        ErrorCode::Storage
    );
    assert_eq!(
        map_spend_error(SpendOOBError::StateMachines(
            AddStateMachinesError::Database(DatabaseError::WriteConflict)
        ))
        .code,
        ErrorCode::Storage
    );
    assert_eq!(
        map_spend_error(SpendOOBError::StateMachines(
            AddStateMachinesError::StateAlreadyExists
        ))
        .code,
        ErrorCode::Internal
    );
}

#[cfg(feature = "v1-modules")]
#[test]
fn reissue_error_mapping() {
    use fedimint_core::config::FederationIdPrefix;
    use fedimint_core::db::DatabaseError;

    let prefix = |text: &str| text.parse::<FederationIdPrefix>().ok();
    let (Some(expected), Some(found)) = (prefix("01010101"), prefix("02020202")) else {
        panic!("eight hex digits are a federation id prefix");
    };

    assert_eq!(
        map_reissue_error(ReissueExternalNotesError::AlreadyReissued).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_reissue_error(ReissueExternalNotesError::WrongFederationId { expected, found }).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_reissue_error(ReissueExternalNotesError::Notes(
            ValidateNotesError::WrongFederationId { expected, found }
        ))
        .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_reissue_error(ReissueExternalNotesError::Notes(
            ValidateNotesError::InvalidSignature { index: 0 }
        ))
        .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_reissue_error(ReissueExternalNotesError::Transaction(
            TransactionSubmitError::Database(DatabaseError::WriteConflict)
        ))
        .code,
        ErrorCode::Storage
    );
    assert_eq!(
        map_receive_fee_quote_error(TransactionSubmitError::Database(
            DatabaseError::WriteConflict
        ))
        .code,
        ErrorCode::Storage
    );
    assert_eq!(
        map_receive_fee_quote_error(TransactionSubmitError::NoPrimaryModule {
            unit: fedimint_core::module::AmountUnit::BITCOIN,
        })
        .code,
        ErrorCode::Internal
    );
    // Notes worth less than the fee to redeem them, in a wallet that cannot front it: the
    // same refusal whether the dry run or the submission itself finds it out.
    let short = || {
        TransactionSubmitError::InsufficientFunds(
            fedimint_client_module::error::InsufficientBalanceError {
                requested_amount: fedimint_core::Amount::from_msats(10),
                total_amount: fedimint_core::Amount::ZERO,
            },
        )
    };
    assert_eq!(
        map_receive_fee_quote_error(short()).code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        map_reissue_error(ReissueExternalNotesError::Transaction(short())).code,
        ErrorCode::InvalidInput
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn close_succeeds_and_reports_closed_while_idle_reclaim_subscriber_remains_alive() {
    use core::future::Future;
    use core::task::{Context, Poll};
    use futures::StreamExt as _;

    use crate::FederationStatus;

    let (stop_tx, rx) = tokio::sync::watch::channel(false);
    let client_slot = Arc::new(tokio::sync::RwLock::new(Some(Arc::new(()))));

    // A stream modeling a mintv2 send subscription undergoing reclaim:
    // yields CancelRequested, then enters an unbounded consensus wait via `wait_holding_client`.
    let slot_clone = client_slot.clone();
    let stream = futures::stream::unfold(0, move |step| {
        let slot = slot_clone.clone();
        let mut stop = rx.clone();
        async move {
            match step {
                0 => Some((Ok(EcashSendState::CancelRequested), 1)),
                1 => {
                    let handle = {
                        let guard = slot.read().await;
                        guard
                            .as_ref()
                            .cloned()
                            .expect("client is live at start of reclaim")
                    };
                    let res = crate::federation::wait_holding_client(
                        handle,
                        async move {
                            let _ = stop.wait_for(|stopping| *stopping).await;
                        },
                        |held| async move {
                            let _held = held;
                            futures::future::pending::<()>().await;
                            Ok(EcashSendState::Canceled)
                        },
                    )
                    .await;
                    Some((res, 2))
                }
                _ => None,
            }
        }
    });

    // Wrapped in the production stream pipeline for send subscriptions.
    let mut subscriber = settled(until_final(Box::pin(stream)));

    // Drive the first item to observe CancelRequested.
    let first = subscriber.next().await;
    assert_eq!(first.unwrap().unwrap(), EcashSendState::CancelRequested);

    // Drive the stream until it is parked waiting on consensus inside `wait_holding_client`.
    {
        let mut next = core::pin::pin!(subscriber.next());
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        for _ in 0..100 {
            assert!(matches!(next.as_mut().poll(&mut cx), Poll::Pending));
            tokio::task::yield_now().await;
        }
    }

    // A detached federation standing in for the lifecycle status checks.
    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [2u8; 32]);
    let federation = crate::federation::FederationInner::detached(db, true);
    assert_eq!(federation.status(), FederationStatus::Running);

    // Mimic `close_federation`:
    // 1. Quiesce takes the client handle and fires the stop signal on the client task group.
    let client = client_slot
        .write()
        .await
        .take()
        .expect("client handle was present");
    let _ = federation.quiesce().await;
    stop_tx.send_replace(true);

    // 2. The federation status is immediately set to Closed.
    federation.set_status(FederationStatus::Closed);

    // 3. shutdown_client needs sole ownership via `Arc::try_unwrap`.
    // Because `wait_holding_client` dropped its handle when `stop` fired,
    // sole ownership is reclaimed cleanly while the subscriber stays alive.
    let mut unwrap_succeeded = false;
    let mut reclaimed = client;
    for _ in 0..100 {
        match Arc::try_unwrap(reclaimed) {
            Ok(_) => {
                unwrap_succeeded = true;
                break;
            }
            Err(stray) => {
                reclaimed = stray;
                fedimint_core::runtime::sleep(core::time::Duration::from_millis(5)).await;
            }
        }
    }

    assert!(
        unwrap_succeeded,
        "shutdown_client should acquire sole ownership even while the idle subscriber is alive"
    );
    assert_eq!(federation.status(), FederationStatus::Closed);

    // Subscriber remains alive in scope.
    drop(subscriber);
}

#[tokio::test(flavor = "multi_thread")]
async fn close_succeeds_immediately_after_issuing_without_polling_the_subscriber_again() {
    use crate::FederationStatus;
    use futures::StreamExt as _;

    let client_slot = Arc::new(tokio::sync::RwLock::new(Some(Arc::new(()))));

    // A stream modeled like `mintv2_receive_subscription`:
    // initial `Issuing`, chained to a final stream that only reaches for the client when polled.
    let slot_clone = client_slot.clone();
    let initial = futures::stream::iter(vec![Ok(EcashReceiveState::Issuing)]);
    let final_stream = futures::stream::once(async move {
        let handle = {
            let guard = slot_clone.read().await;
            guard
                .as_ref()
                .cloned()
                .expect("client is live when final stream is polled")
        };
        let (stop_tx, rx) = tokio::sync::watch::channel(false);
        let _ = stop_tx;
        crate::federation::wait_holding_client(
            handle,
            async move {
                let mut rx = rx;
                let _ = rx.wait_for(|stopping| *stopping).await;
            },
            |held| async move {
                let _held = held;
                futures::future::pending::<()>().await;
                Ok(EcashReceiveState::Done)
            },
        )
        .await
    });

    let mut subscriber = until_final(Box::pin(initial.chain(final_stream)));

    // Read exactly one `Issuing` update, then do not poll again.
    let first = subscriber.next().await;
    assert_eq!(first.unwrap().unwrap(), EcashReceiveState::Issuing);

    // A detached federation standing in for lifecycle status checks.
    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [3u8; 32]);
    let federation = crate::federation::FederationInner::detached(db, true);
    assert_eq!(federation.status(), FederationStatus::Running);

    // Mimic `close_federation`:
    // Quiesce takes the client handle and sets status to Closed.
    let client = client_slot
        .write()
        .await
        .take()
        .expect("client handle was present");
    let _ = federation.quiesce().await;
    federation.set_status(FederationStatus::Closed);

    // shutdown_client demands the last reference via Arc::try_unwrap.
    // Because the chained final_stream was never polled and holds no client handle,
    // this succeeds immediately on the very first try without waiting out retries.
    assert_eq!(Arc::strong_count(&client), 1);
    let unwrap = Arc::try_unwrap(client);
    assert!(
        unwrap.is_ok(),
        "an idle subscriber after Issuing must not retain client ownership"
    );
    assert_eq!(federation.status(), FederationStatus::Closed);

    // Subscriber remains alive in scope throughout close.
    drop(subscriber);
}
