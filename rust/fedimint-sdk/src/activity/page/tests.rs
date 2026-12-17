use std::any::Any;

use fedimint_core::db::Database;
use fedimint_core::util::{BoxFuture, BoxStream};

use super::*;
use crate::db::{federation_namespace, in_memory_root};
use crate::lightning::fixtures::{
    receive_details, receive_details_json, send_details, send_details_json,
};
use crate::lightning::{LnReceiveDriver, LnSendDriver};
use crate::operation::kinds;
use crate::{Amount, Direction, EcashSendState, LnReceiveState, LnSendState};

/// An operation id with the given last byte, the rest zero, so a test can build several
/// distinct ids by a small number alone.
fn id_bytes(n: u8) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[31] = n;
    bytes
}

/// The public [`OperationId`] for [`id_bytes`], to compare against a row's
/// [`ActivityItem::operation_id`].
fn opid(n: u8) -> OperationId {
    OperationId::from_upstream(UpstreamOperationId(id_bytes(n)))
}

/// Writes one operation's record and its index entry together, mirroring
/// `FederationInner::write_record`.
async fn write(db: &Database, id: [u8; 32], record: OperationRecord) {
    let id = UpstreamOperationId(id);
    let created_at = record.created_at;
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &record).await;
    dbtx.insert_entry(&OperationIndexKey { created_at, id }, &())
        .await;
    dbtx.commit_tx().await;
}

/// The record most tests need: a readable schema, no phase and no cancellation. The one test
/// that needs a different schema version overrides it on the returned struct.
fn record(
    kind: &str,
    module: &str,
    created_at: u64,
    details: String,
    final_state: Option<String>,
) -> OperationRecord {
    OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: kind.to_owned(),
        module: module.to_owned(),
        created_at,
        details,
        phase: None,
        cancel_requested_at: None,
        final_state,
    }
}

fn ids(activity: &ActivityPage) -> Vec<OperationId> {
    activity
        .items
        .iter()
        .map(|item| item.operation_id.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn pages_run_newest_first_and_continue_through_the_cursor() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let details = receive_details_json(&receive_details());
    let claimed = LnReceiveDriver
        .encode_state(&LnReceiveState::Claimed)
        .expect("encode");
    for n in 1..=5u8 {
        write(
            &db,
            id_bytes(n),
            record(
                kinds::LN_RECEIVE,
                "lnv2",
                u64::from(n),
                details.clone(),
                Some(claimed.clone()),
            ),
        )
        .await;
    }

    let first = page(&federation, None, 2).await.expect("first page");
    assert_eq!(ids(&first), vec![opid(5), opid(4)]);
    let cursor = first.next.expect("three rows remain");

    let second = page(&federation, Some(cursor), 2)
        .await
        .expect("second page");
    assert_eq!(ids(&second), vec![opid(3), opid(2)]);
    let cursor = second.next.expect("one row remains");

    let third = page(&federation, Some(cursor), 2).await.expect("last page");
    assert_eq!(ids(&third), vec![opid(1)]);
    assert!(third.next.is_none());
}

/// A claimed deposit is a row, with what arrived as its amount.
#[tokio::test(flavor = "multi_thread")]
async fn a_claimed_deposit_is_a_row_with_what_arrived() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let txid = "11".repeat(32);
    let details = serde_json::json!({
        "address": "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl",
        "txid": txid,
        "gross_deposited_sats": 100_000u64,
        "fee_msats": 1_500u64,
        "fee_breakdown": {
            "peg_in_msats": 1_000u64,
            "network_claim_msats": 0u64,
            "primary_module_msats": 400u64,
            "dust_msats": 100u64,
        },
        "net_credit_msats": 99_998_500u64,
        "created_at": 1_700_000_000_000u64,
    })
    .to_string();
    let claimed = crate::onchain::OnchainReceiveDriver
        .encode_state(&crate::OnchainReceiveState::Claimed {
            txid: txid.parse().expect("a well-formed transaction id"),
            gross_deposited: crate::Sats::from_sats(100_000),
            net_credit: Amount::from_msats(99_998_500),
        })
        .expect("encode");
    write(
        &db,
        id_bytes(1),
        record(
            kinds::ONCHAIN_RECEIVE,
            "walletv2",
            1_700_000_000_000,
            details,
            Some(claimed),
        ),
    )
    .await;

    let activity = page(&federation, None, 10).await.expect("one row");
    assert_eq!(activity.items.len(), 1);
    let row = &activity.items[0];
    assert_eq!(row.kind, OperationKind::OnchainReceive);
    assert_eq!(row.status, ActivityStatus::Success);
    assert!(row.is_final);
    assert_eq!(row.amount, Some(Amount::from_msats(100_000_000)));
    assert_eq!(row.fee, Some(Amount::from_msats(1_500)));
    assert_eq!(row.direction, Some(Direction::Incoming));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_rows_created_in_the_same_millisecond_are_ordered_by_id_and_never_repeated() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let details = receive_details_json(&receive_details());
    let claimed = LnReceiveDriver
        .encode_state(&LnReceiveState::Claimed)
        .expect("encode");
    for n in 1..=3u8 {
        write(
            &db,
            id_bytes(n),
            record(
                kinds::LN_RECEIVE,
                "lnv2",
                1_000,
                details.clone(),
                Some(claimed.clone()),
            ),
        )
        .await;
    }

    let mut seen = Vec::new();
    let mut cursor = None;
    for _ in 0..3 {
        let one_page = page(&federation, cursor, 1).await.expect("a page");
        assert_eq!(one_page.items.len(), 1);
        seen.push(one_page.items[0].operation_id.clone());
        cursor = one_page.next;
    }
    assert!(cursor.is_none());
    // The index orders a tie on `created_at` by descending id, the same as the walk orders
    // everything else.
    assert_eq!(seen, vec![opid(3), opid(2), opid(1)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_zero_limit_is_refused() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let err = page(&federation, None, 0)
        .await
        .expect_err("zero is not a valid limit");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cursor_from_another_federation_is_refused() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let other = "00".repeat(32).parse::<FederationId>().expect("valid");
    let cursor = Cursor::new(other, 0, opid(1));

    let err = page(&federation, Some(cursor), 1)
        .await
        .expect_err("a cursor from another federation is refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_federation_says_so() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, false);
    let err = page(&federation, None, 1)
        .await
        .expect_err("a closed federation refuses to page");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_ending_is_read_from_the_record() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let details = send_details();
    let success = LnSendState::Success {
        preimage: "11".repeat(32).parse().expect("a preimage"),
        fee: Amount::from_msats(1_000),
        route: details.route.clone(),
    };
    let encoded = LnSendDriver.encode_state(&success).expect("encode");
    write(
        &db,
        id_bytes(1),
        record(
            kinds::LN_SEND,
            "lnv2",
            1_700_000_000_000,
            send_details_json(&details),
            Some(encoded),
        ),
    )
    .await;

    // No client exists on a detached federation, so a successful call here also proves no
    // refresh was attempted: reading the current state would have failed with
    // `FederationClosed`.
    let activity = page(&federation, None, 10)
        .await
        .expect("no refresh needed");
    assert_eq!(activity.items.len(), 1);
    let row = &activity.items[0];
    assert_eq!(row.status, ActivityStatus::Success);
    assert!(row.is_final);
    assert_eq!(row.amount, Some(Amount::from_msats(100_000)));
    assert_eq!(row.fee, Some(Amount::from_msats(1_000)));
    assert_eq!(row.direction, Some(Direction::Outgoing));
    assert_eq!(row.kind, OperationKind::LnSend);
    assert_eq!(row.time, Timestamp::from_epoch_millis(1_700_000_000_000));
}

#[tokio::test(flavor = "multi_thread")]
async fn every_lightning_ending_lands_in_its_bucket() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let send_details = send_details_json(&send_details());
    let receive_details = receive_details_json(&receive_details());

    let refunded = LnSendDriver
        .encode_state(&LnSendState::Refunded)
        .expect("encode");
    write(
        &db,
        id_bytes(1),
        record(
            kinds::LN_SEND,
            "lnv2",
            1,
            send_details.clone(),
            Some(refunded),
        ),
    )
    .await;

    let failed = LnSendDriver
        .encode_state(&LnSendState::Failed {
            reason: "gone".to_owned(),
        })
        .expect("encode");
    write(
        &db,
        id_bytes(2),
        record(kinds::LN_SEND, "lnv2", 2, send_details, Some(failed)),
    )
    .await;

    let claimed = LnReceiveDriver
        .encode_state(&LnReceiveState::Claimed)
        .expect("encode");
    write(
        &db,
        id_bytes(3),
        record(
            kinds::LN_RECEIVE,
            "lnv2",
            3,
            receive_details.clone(),
            Some(claimed),
        ),
    )
    .await;

    let canceled = LnReceiveDriver
        .encode_state(&LnReceiveState::Canceled {
            reason: "withdrawn".to_owned(),
        })
        .expect("encode");
    write(
        &db,
        id_bytes(4),
        record(
            kinds::LN_RECEIVE,
            "lnv2",
            4,
            receive_details.clone(),
            Some(canceled),
        ),
    )
    .await;

    let expired = LnReceiveDriver
        .encode_state(&LnReceiveState::Expired)
        .expect("encode");
    write(
        &db,
        id_bytes(5),
        record(
            kinds::LN_RECEIVE,
            "lnv2",
            5,
            receive_details.clone(),
            Some(expired),
        ),
    )
    .await;

    let failed_receive = LnReceiveDriver
        .encode_state(&LnReceiveState::Failed)
        .expect("encode");
    write(
        &db,
        id_bytes(6),
        record(
            kinds::LN_RECEIVE,
            "lnv2",
            6,
            receive_details,
            Some(failed_receive),
        ),
    )
    .await;

    let activity = page(&federation, None, 10).await.expect("a page");
    let by_id = |n: u8| {
        activity
            .items
            .iter()
            .find(|item| item.operation_id == opid(n))
            .unwrap_or_else(|| panic!("operation {n} was not listed"))
    };
    assert_eq!(by_id(1).status, ActivityStatus::Refunded);
    assert_eq!(by_id(2).status, ActivityStatus::Failed);
    let claimed_row = by_id(3);
    assert_eq!(claimed_row.status, ActivityStatus::Success);
    assert_eq!(claimed_row.direction, Some(Direction::Incoming));
    assert_eq!(claimed_row.amount, Some(Amount::from_msats(100_000)));
    assert_eq!(claimed_row.fee, Some(Amount::from_msats(500)));
    assert_eq!(by_id(4).status, ActivityStatus::Canceled);
    assert_eq!(by_id(5).status, ActivityStatus::Canceled);
    assert_eq!(by_id(6).status, ActivityStatus::Failed);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ending_this_build_cannot_read_is_unknown_and_final() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    write(
        &db,
        id_bytes(1),
        record(
            kinds::LN_SEND,
            "lnv2",
            1,
            send_details_json(&send_details()),
            Some(r#"{"Settled":{}}"#.to_owned()),
        ),
    )
    .await;

    let activity = page(&federation, None, 10).await.expect("a page");
    assert_eq!(activity.items.len(), 1);
    let row = &activity.items[0];
    assert_eq!(row.status, ActivityStatus::Unknown);
    assert!(row.is_final);
    assert_eq!(row.amount, None);
    assert_eq!(row.fee, None);
    assert_eq!(row.direction, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_of_an_unknown_kind_is_listed_without_numbers() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    write(
        &db,
        id_bytes(1),
        record("widget", "widget", 1, "{}".to_owned(), None),
    )
    .await;
    write(
        &db,
        id_bytes(2),
        record(
            "widget",
            "widget",
            2,
            "{}".to_owned(),
            Some("done".to_owned()),
        ),
    )
    .await;

    let activity = page(&federation, None, 10).await.expect("a page");
    let running = activity
        .items
        .iter()
        .find(|item| item.operation_id == opid(1))
        .expect("listed");
    let finished = activity
        .items
        .iter()
        .find(|item| item.operation_id == opid(2))
        .expect("listed");

    for row in [running, finished] {
        assert_eq!(row.kind, OperationKind::Unknown);
        assert_eq!(row.status, ActivityStatus::Unknown);
        assert_eq!(row.amount, None);
        assert_eq!(row.fee, None);
        assert_eq!(row.direction, None);
    }
    assert!(!running.is_final);
    assert!(finished.is_final);
}

/// What a build with the multisig facade records for a deposit, a payout and a sweep, each
/// ended, spelled out rather than encoded by the facade, which a build without it lacks.
fn multisig_records() -> [(u8, OperationRecord); 4] {
    let account = "aa".repeat(32);
    let module = "multi_sig_stability_pool";
    [
        (
            1,
            record(
                "multisig_deposit",
                module,
                1,
                serde_json::json!({
                    "account_id": account,
                    "amount_msats": 300_000,
                    "created_at_epoch_ms": 1,
                })
                .to_string(),
                Some("Done".to_owned()),
            ),
        ),
        (
            2,
            record(
                "multisig_transfer",
                module,
                2,
                serde_json::json!({
                    "account_id": account,
                    "denomination": 0,
                    "value": 200_000,
                    "currency": "",
                    "created_at_epoch_ms": 2,
                })
                .to_string(),
                Some("Done".to_owned()),
            ),
        ),
        (
            3,
            record(
                "multisig_sweep",
                module,
                3,
                serde_json::json!({ "amount_msats": 200_000, "created_at_epoch_ms": 3 })
                    .to_string(),
                Some("Done:200000".to_owned()),
            ),
        ),
        (
            4,
            record(
                "multisig_sweep",
                module,
                4,
                serde_json::json!({ "amount_msats": null, "created_at_epoch_ms": 4 }).to_string(),
                Some("Failed:refused".to_owned()),
            ),
        ),
    ]
}

#[cfg(not(feature = "multisig"))]
#[tokio::test(flavor = "multi_thread")]
async fn multisig_records_are_unknown_and_kept_without_the_feature() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    for (n, record) in multisig_records() {
        write(&db, id_bytes(n), record).await;
    }

    let activity = page(&federation, None, 10).await.expect("a page");
    for (n, record) in multisig_records() {
        let row = activity
            .items
            .iter()
            .find(|item| item.operation_id == opid(n))
            .expect("listed");
        assert_eq!(row.kind, OperationKind::Unknown);
        assert_eq!(row.status, ActivityStatus::Unknown);
        assert!(row.is_final);
        assert_eq!((row.amount, row.fee, row.direction), (None, None, None));
        // Left as it was, for a build with the facade to read again.
        let stored = db
            .begin_transaction_nc()
            .await
            .get_value(&OperationRecordKey(UpstreamOperationId(id_bytes(n))))
            .await;
        assert_eq!(stored, Some(record));
    }
}

#[cfg(feature = "multisig")]
#[tokio::test(flavor = "multi_thread")]
async fn multisig_records_read_back_as_their_kinds() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    for (n, record) in multisig_records() {
        write(&db, id_bytes(n), record).await;
    }

    let activity = page(&federation, None, 10).await.expect("a page");
    let row = |n: u8| {
        activity
            .items
            .iter()
            .find(|item| item.operation_id == opid(n))
            .expect("listed")
    };
    assert_eq!(row(1).kind, OperationKind::MultisigDeposit);
    assert_eq!(row(1).status, ActivityStatus::Success);
    assert_eq!(row(1).amount, Some(Amount::from_msats(300_000)));
    assert_eq!(row(1).direction, Some(Direction::Outgoing));
    assert_eq!(row(2).kind, OperationKind::MultisigTransfer);
    assert_eq!(row(2).status, ActivityStatus::Success);
    assert_eq!(row(2).amount, Some(Amount::from_msats(200_000)));
    assert_eq!(row(3).kind, OperationKind::MultisigSweep);
    assert_eq!(row(3).status, ActivityStatus::Success);
    assert_eq!(row(3).amount, Some(Amount::from_msats(200_000)));
    assert_eq!(row(3).direction, Some(Direction::Incoming));
    assert_eq!(row(4).kind, OperationKind::MultisigSweep);
    assert_eq!(row(4).status, ActivityStatus::Failed);
    assert_eq!(row(4).amount, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_schema_newer_than_this_build_is_unknown() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let details = send_details();
    let success = LnSendState::Success {
        preimage: "11".repeat(32).parse().expect("a preimage"),
        fee: Amount::from_msats(1_000),
        route: details.route.clone(),
    };
    let encoded = LnSendDriver.encode_state(&success).expect("encode");
    write(
        &db,
        id_bytes(1),
        OperationRecord {
            schema_version: 2,
            ..record(
                kinds::LN_SEND,
                "lnv2",
                1,
                send_details_json(&details),
                Some(encoded),
            )
        },
    )
    .await;

    let activity = page(&federation, None, 10).await.expect("a page");
    assert_eq!(activity.items.len(), 1);
    let row = &activity.items[0];
    assert_eq!(row.kind, OperationKind::LnSend);
    assert_eq!(row.status, ActivityStatus::Unknown);
    assert!(row.is_final);
    assert_eq!(row.amount, None);
    assert_eq!(row.fee, None);
    assert_eq!(row.direction, None);
}

// The v1 mint's send driver is what reports this record's state.
#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_row_with_no_recorded_ending_is_refreshed_through_its_driver() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    write(
        &db,
        id_bytes(1),
        record(kinds::ECASH_SEND, "mint", 1, String::new(), None),
    )
    .await;

    let activity = page(&federation, None, 10).await.expect("a page");
    assert_eq!(activity.items.len(), 1);
    let row = &activity.items[0];
    assert_eq!(row.status, ActivityStatus::Success);
    assert!(row.is_final);
    // The probe driver has no details to decode, so the outcome is known but the figures
    // are not: this is the details-unreadable path, not the `Unknown`-status one.
    assert_eq!(row.amount, None);
    assert_eq!(row.fee, None);
    assert_eq!(row.direction, None);

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(UpstreamOperationId(id_bytes(1))))
        .await
        .expect("the record still exists");
    assert!(
        record.final_state.is_some(),
        "the refresh recorded the final state it observed"
    );
}

/// A driver whose `current` answers a chosen error, so a refresh can be made to fail in a
/// chosen way without a real client.
struct FailingDriver {
    error: ErrorCode,
}

impl Driver<EcashSendState> for FailingDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<EcashSendState>> {
        Box::pin(async move { Err(Error::new(self.error, "chosen by the test")) })
    }

    fn subscribe<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<EcashSendState>>>> {
        Box::pin(async move { Err(Error::new(self.error, "chosen by the test")) })
    }

    fn same_state(&self, previous: &EcashSendState, next: &EcashSendState) -> bool {
        previous == next
    }

    fn encode_state(&self, _state: &EcashSendState) -> Result<String> {
        Err(Error::new(ErrorCode::Internal, "not exercised"))
    }

    fn decode_state(&self, _encoded: &str) -> Result<EcashSendState> {
        Err(Error::new(ErrorCode::Internal, "not exercised"))
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(
            ErrorCode::Internal,
            "the failing driver has no details",
        ))
    }
}

fn a_pending_ecash_send(federation: &Arc<FederationInner>) -> Arc<OperationInner> {
    Arc::new(OperationInner {
        federation: federation.clone(),
        id: UpstreamOperationId(id_bytes(1)),
        record: OperationRecord {
            schema_version: 1,
            kind: kinds::ECASH_SEND.to_owned(),
            module: "mint".to_owned(),
            created_at: 1,
            details: String::new(),
            phase: None,
            cancel_requested_at: None,
            final_state: None,
        },
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_that_fails_is_an_unknown_outcome_with_the_recorded_finality() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    // `Operation::state` reloads the record before calling the driver, so the id it is
    // called for must actually have one.
    write(
        &db,
        id_bytes(1),
        record(kinds::ECASH_SEND, "mint", 1, String::new(), None),
    )
    .await;
    let inner = a_pending_ecash_send(&federation);

    let item = typed(
        inner.clone(),
        Arc::new(FailingDriver {
            error: ErrorCode::Internal,
        }) as Arc<dyn Driver<EcashSendState>>,
        OperationKind::EcashSend,
    )
    .await
    .expect("an unrecognised refresh error still yields a row");
    assert_eq!(item.status, ActivityStatus::Unknown);
    assert!(!item.is_final);
    assert_eq!((item.amount, item.fee, item.direction), (None, None, None));

    let err = typed(
        inner.clone(),
        Arc::new(FailingDriver {
            error: ErrorCode::Storage,
        }) as Arc<dyn Driver<EcashSendState>>,
        OperationKind::EcashSend,
    )
    .await
    .expect_err("a storage failure propagates");
    assert_eq!(err.code, ErrorCode::Storage);

    let err = typed(
        inner,
        Arc::new(FailingDriver {
            error: ErrorCode::FederationClosed,
        }) as Arc<dyn Driver<EcashSendState>>,
        OperationKind::EcashSend,
    )
    .await
    .expect_err("a federation-closed failure propagates");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}
