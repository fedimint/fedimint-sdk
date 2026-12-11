use fedimint_core::bitcoin;

use super::fixtures::{ADDRESS, a_walletv2_claim, log, txid, write_log_entry};
#[cfg(feature = "v1-modules")]
use super::fixtures::{LOGGED_AT, a_paid_v1_address};
use super::*;
use crate::FederationStatus;
#[cfg(feature = "v1-modules")]
use crate::OperationKind;
use crate::db::{OperationRecord, OperationRecordKey, federation_namespace, in_memory_root};
use crate::onchain::wire;

fn a_federation() -> (Database, Arc<FederationInner>) {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    (db.clone(), FederationInner::detached(db, true))
}

fn operation(byte: u8) -> OperationId {
    OperationId([byte; 32])
}

fn outpoint(byte: u8, vout: u32) -> bitcoin::OutPoint {
    bitcoin::OutPoint {
        txid: txid(byte),
        vout,
    }
}

async fn record(db: &Database, id: OperationId) -> Option<OperationRecord> {
    db.begin_transaction_nc()
        .await
        .get_value(&OperationRecordKey(id))
        .await
}

async fn position(db: &Database) -> Option<u64> {
    db.begin_transaction_nc()
        .await
        .get_value(&DepositCursorKey)
        .await
}

/// Writes a receive record with `details` under `id`.
async fn a_receive_record(
    federation: &Arc<FederationInner>,
    id: OperationId,
    module: &str,
    details: &serde_json::Value,
) {
    federation
        .create_operation(
            id,
            kinds::ONCHAIN_RECEIVE,
            module,
            details,
            Arc::new(crate::onchain::OnchainReceiveDriver)
                as Arc<dyn crate::operation::Driver<OnchainReceiveState>>,
        )
        .await
        .expect("create");
}

/// Waits until `subscription` has a `next` in flight: the call takes the cursor's lock
/// before anything else and holds it for as long as it runs.
async fn until_waiting(subscription: &Subscription) {
    while subscription.cursor.try_lock().is_ok() {
        tokio::task::yield_now().await;
    }
}

#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_v1_address_is_an_operation_only_once_its_payment_is_announced() {
    let (db, federation) = a_federation();
    let id = operation(1);
    write_log_entry(&db, id, "wallet", v1::fixtures::allocation(ADDRESS)).await;

    // An address that was handed out is not an operation: not when it is looked up, and
    // not when the client's log is reconciled.
    assert!(federation.operation(id).await.expect("lookup").is_none());
    federation.reconcile_operations().await.expect("reconcile");
    pick_up_deposits(&federation).await.expect("pick up");
    assert_eq!(record(&db, id).await, None);
    // So it holds nothing open: the erase guard has nothing to count.
    assert!(
        !federation
            .has_seen_unclaimed_deposit()
            .await
            .expect("the guard")
    );

    log(
        &db,
        0,
        v1::fixtures::announcement(id, txid(1), 70_000, LOGGED_AT),
    )
    .await;
    pick_up_deposits(&federation).await.expect("pick up");
    // The deposit the wallet has found and not yet claimed does hold the federation open.
    assert!(
        federation
            .has_seen_unclaimed_deposit()
            .await
            .expect("the guard")
    );

    let stored = record(&db, id).await.expect("the deposit has its record");
    assert_eq!(stored.kind, kinds::ONCHAIN_RECEIVE);
    assert_eq!(stored.module, "wallet");
    assert_eq!(stored.final_state, None);
    // Dated from the announcement, not from when the address was handed out, on the record
    // and in its details.
    assert_eq!(stored.created_at, LOGGED_AT / 1000);
    let details = wire::decode_receive_details(&stored.details).expect("a deposit's details");
    assert_eq!(
        details.created_at,
        crate::Timestamp::from_epoch_millis(LOGGED_AT / 1000)
    );
    assert_eq!(details.address.to_string(), ADDRESS);
    assert_eq!(details.txid.to_string(), txid(1).to_string());
    assert_eq!(details.gross_deposited, crate::Sats::from_sats(70_000));
    assert_eq!(details.net_credit, None);

    let found = federation
        .operation(id)
        .await
        .expect("lookup")
        .expect("the deposit is an operation");
    assert_eq!(found.kind(), OperationKind::OnchainReceive);
    assert!(found.as_onchain_receive().is_some());
}

#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_second_payment_to_a_v1_address_is_not_a_second_deposit() {
    let (db, federation) = a_federation();
    let id = operation(1);
    a_paid_v1_address(&db, id, txid(1), 0).await;
    // The module claims every payment to an address under the address's own operation.
    log(
        &db,
        1,
        v1::fixtures::announcement(id, txid(2), 30_000, LOGGED_AT + 1),
    )
    .await;

    let (first, reached) = scan(&federation, 0, |_| true).await.expect("scan");
    assert_eq!((first, reached), (Some(id), 1));
    let (second, reached) = scan(&federation, reached, |_| true).await.expect("scan");
    assert_eq!((second, reached), (None, 2));

    // The record goes on describing the payment it was written for.
    let stored = record(&db, id).await.expect("the deposit has its record");
    let details = wire::decode_receive_details(&stored.details).expect("a deposit's details");
    assert_eq!(details.txid.to_string(), txid(1).to_string());
    assert_eq!(details.gross_deposited, crate::Sats::from_sats(70_000));
}

#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn an_announcement_of_something_that_is_not_an_address_records_nothing() {
    let (db, federation) = a_federation();
    // No log entry at all, and one that is a withdrawal.
    let unknown = operation(1);
    let withdrawal = operation(2);
    write_log_entry(
        &db,
        withdrawal,
        "wallet",
        serde_json::json!({
            "variant": {
                "withdraw": {
                    "address": ADDRESS,
                    "amount": 25_000,
                    "fee": { "fee_rate": { "sats_per_kvb": 10_000 }, "total_weight": 4_000 },
                    "change": [],
                },
            },
            "extra_meta": {},
        }),
    )
    .await;
    log(
        &db,
        0,
        v1::fixtures::announcement(unknown, txid(1), 70_000, LOGGED_AT),
    )
    .await;
    log(
        &db,
        1,
        v1::fixtures::announcement(withdrawal, txid(2), 70_000, LOGGED_AT),
    )
    .await;

    assert_eq!(
        scan(&federation, 0, |_| true).await.expect("scan"),
        (None, 2)
    );
    assert_eq!(record(&db, unknown).await, None);
    assert_eq!(record(&db, withdrawal).await, None);
}

#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_pass_resumes_where_the_last_one_stopped_and_changes_nothing_it_already_wrote() {
    let (db, federation) = a_federation();
    assert_eq!(position(&db).await, None);
    pick_up_deposits(&federation).await.expect("pick up");
    // Nothing to read, so nothing to remember.
    assert_eq!(position(&db).await, None);

    let first = operation(1);
    a_paid_v1_address(&db, first, txid(1), 0).await;
    pick_up_deposits(&federation).await.expect("pick up");
    assert_eq!(position(&db).await, Some(1));
    let written = record(&db, first)
        .await
        .expect("the deposit has its record");

    pick_up_deposits(&federation).await.expect("pick up");
    assert_eq!(position(&db).await, Some(1));
    assert_eq!(record(&db, first).await, Some(written.clone()));

    let second = operation(2);
    a_paid_v1_address(&db, second, txid(2), 1).await;
    pick_up_deposits(&federation).await.expect("pick up");
    assert_eq!(position(&db).await, Some(2));
    assert!(record(&db, second).await.is_some());
    assert_eq!(record(&db, first).await, Some(written));

    // Reading every announcement again, as a subscription opened at the start of the log
    // does, changes nothing either.
    let before = [record(&db, first).await, record(&db, second).await];
    assert_eq!(
        scan(&federation, 0, |_| false).await.expect("scan"),
        (None, 2)
    );
    assert_eq!(
        [record(&db, first).await, record(&db, second).await],
        before
    );
}

/// A pass starts at the stored position, not at the start of the log: what lies before it
/// is not read again.
#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_pass_reads_nothing_before_the_stored_position() {
    let (db, federation) = a_federation();
    let before = operation(1);
    a_paid_v1_address(&db, before, txid(1), 0).await;
    remember(&db, 1).await.expect("store");

    pick_up_deposits(&federation).await.expect("pick up");
    assert_eq!(record(&db, before).await, None);
    assert_eq!(position(&db).await, Some(1));

    let after = operation(2);
    a_paid_v1_address(&db, after, txid(2), 1).await;
    pick_up_deposits(&federation).await.expect("pick up");
    assert_eq!(record(&db, before).await, None);
    assert!(record(&db, after).await.is_some());
    assert_eq!(position(&db).await, Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_stored_position_never_moves_backwards() {
    let (db, _federation) = a_federation();
    remember(&db, 5).await.expect("store");
    remember(&db, 3).await.expect("store");
    assert_eq!(position(&db).await, Some(5));
    remember(&db, 6).await.expect("store");
    assert_eq!(position(&db).await, Some(6));
}

/// A record that cannot be read is left alone, and the deposits announced after it still
/// get theirs.
#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_record_does_not_hold_up_the_deposits_after_it() {
    let (db, federation) = a_federation();
    let unreadable = operation(1);
    write_log_entry(&db, unreadable, "wallet", v1::fixtures::allocation(ADDRESS)).await;
    let not_a_deposit = serde_json::json!({ "not": "a deposit record" });
    a_receive_record(&federation, unreadable, "wallet", &not_a_deposit).await;
    let written = record(&db, unreadable).await;
    log(
        &db,
        0,
        v1::fixtures::announcement(unreadable, txid(1), 70_000, LOGGED_AT),
    )
    .await;
    let later = operation(2);
    a_paid_v1_address(&db, later, txid(2), 1).await;

    pick_up_deposits(&federation).await.expect("pick up");

    assert_eq!(record(&db, unreadable).await, written);
    assert!(record(&db, later).await.is_some());
    assert_eq!(position(&db).await, Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_walletv2_record_does_not_hold_up_the_deposits_after_it() {
    let (db, federation) = a_federation();
    let unreadable = operation(1);
    let not_a_deposit = serde_json::json!({ "not": "a deposit record" });
    a_receive_record(&federation, unreadable, "walletv2", &not_a_deposit).await;
    let written = record(&db, unreadable).await;
    a_walletv2_claim(&db, unreadable, outpoint(3, 0), 0).await;
    let later = operation(2);
    a_walletv2_claim(&db, later, outpoint(3, 1), 1).await;

    pick_up_deposits(&federation).await.expect("pick up");

    assert_eq!(record(&db, unreadable).await, written);
    assert!(record(&db, later).await.is_some());
    assert_eq!(position(&db).await, Some(2));
}

/// Coming up is when a deposit the wallet found in an earlier run, with nothing reading its
/// announcements, gets its record.
#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_federation_coming_up_records_the_deposits_found_before() {
    let (db, federation) = a_federation();
    let on_v1 = operation(1);
    a_paid_v1_address(&db, on_v1, txid(1), 0).await;
    let on_v2 = operation(2);
    a_walletv2_claim(&db, on_v2, outpoint(3, 1), 1).await;

    crate::federation::reconcile_on_open(&federation).await;

    let v1_record = record(&db, on_v1).await.expect("the v1 deposit");
    assert_eq!(v1_record.kind, kinds::ONCHAIN_RECEIVE);
    let v2_record = record(&db, on_v2).await.expect("the walletv2 deposit");
    assert_eq!(v2_record.kind, kinds::ONCHAIN_RECEIVE);
    assert_eq!(position(&db).await, Some(2));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_walletv2_claim_is_an_operation_under_its_own_id() {
    let (db, federation) = a_federation();
    let id = operation(1);
    let paid = outpoint(3, 1);
    write_log_entry(
        &db,
        id,
        "walletv2",
        v2::fixtures::claim(ADDRESS, 100_000, paid),
    )
    .await;
    log(
        &db,
        0,
        v2::fixtures::announcement(id, ADDRESS, 100_000, paid),
    )
    .await;

    pick_up_deposits(&federation).await.expect("pick up");

    let stored = record(&db, id).await.expect("the deposit has its record");
    assert_eq!(stored.kind, kinds::ONCHAIN_RECEIVE);
    assert_eq!(stored.module, "walletv2");
    let details = wire::decode_receive_details(&stored.details).expect("a deposit's details");
    assert_eq!(details.address.to_string(), ADDRESS);
    assert_eq!(details.txid.to_string(), txid(3).to_string());
    assert_eq!(details.gross_deposited, crate::Sats::from_sats(100_000));
    assert_eq!(position(&db).await, Some(1));
}

/// The module logs a claim's entry before it announces the claim, so a federation can come
/// up with the entry and no announcement yet. Reconciling the log is enough for the record.
#[tokio::test(flavor = "multi_thread")]
async fn a_walletv2_claim_is_recorded_from_its_log_entry_alone() {
    let (db, federation) = a_federation();
    let id = operation(1);
    write_log_entry(
        &db,
        id,
        "walletv2",
        v2::fixtures::claim(ADDRESS, 100_000, outpoint(3, 1)),
    )
    .await;

    federation.reconcile_operations().await.expect("reconcile");

    let stored = record(&db, id).await.expect("the deposit has its record");
    assert_eq!(stored.kind, kinds::ONCHAIN_RECEIVE);
}

/// The federation rejected a claim and the module made another of the same output: one
/// deposit, so one record, under the claim that was recorded first.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_claim_of_a_walletv2_deposit_gets_no_record_of_its_own() {
    let (db, federation) = a_federation();
    let rejected = operation(1);
    let retried = operation(2);
    let paid = outpoint(3, 1);
    for (at, id) in [(0, rejected), (1, retried)] {
        write_log_entry(
            &db,
            id,
            "walletv2",
            v2::fixtures::claim(ADDRESS, 100_000, paid),
        )
        .await;
        log(
            &db,
            at,
            v2::fixtures::announcement(id, ADDRESS, 100_000, paid),
        )
        .await;
    }

    let (first, reached) = scan(&federation, 0, |_| true).await.expect("scan");
    assert_eq!((first, reached), (Some(rejected), 1));
    let (second, reached) = scan(&federation, reached, |_| true).await.expect("scan");
    assert_eq!((second, reached), (None, 2));

    assert!(record(&db, rejected).await.is_some());
    assert_eq!(record(&db, retried).await, None);
    assert!(
        federation
            .operation(retried)
            .await
            .expect("lookup")
            .is_none()
    );
    let meta = v2::fixtures::claim(ADDRESS, 100_000, paid);
    assert!(log_entry_is_not_an_operation(&federation, retried, "walletv2", &meta).await);
    // The record's own entry is still an operation, as far as this question goes.
    assert!(!log_entry_is_not_an_operation(&federation, rejected, "walletv2", &meta).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_outputs_of_one_transaction_are_two_walletv2_deposits() {
    let (db, federation) = a_federation();
    for (at, id, vout) in [(0, operation(1), 0), (1, operation(2), 1)] {
        let paid = outpoint(3, vout);
        write_log_entry(
            &db,
            id,
            "walletv2",
            v2::fixtures::claim(ADDRESS, 100_000, paid),
        )
        .await;
        log(
            &db,
            at,
            v2::fixtures::announcement(id, ADDRESS, 100_000, paid),
        )
        .await;
    }

    pick_up_deposits(&federation).await.expect("pick up");

    assert!(record(&db, operation(1)).await.is_some());
    assert!(record(&db, operation(2)).await.is_some());
}

/// Reconciling the log walks it newest first and knows nothing of the announcements, and it
/// still never gives one deposit two records.
#[tokio::test(flavor = "multi_thread")]
async fn reconciliation_never_records_one_walletv2_deposit_twice() {
    let (db, federation) = a_federation();
    let paid = outpoint(3, 1);
    for id in [operation(1), operation(2)] {
        write_log_entry(
            &db,
            id,
            "walletv2",
            v2::fixtures::claim(ADDRESS, 100_000, paid),
        )
        .await;
    }

    federation.reconcile_operations().await.expect("reconcile");

    let recorded = [operation(1), operation(2)];
    let mut count = 0;
    for id in recorded {
        if record(&db, id).await.is_some() {
            count += 1;
        }
    }
    assert_eq!(count, 1);
}

#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_hands_out_only_what_is_announced_after_it_was_opened() {
    let (db, federation) = a_federation();
    let earlier = operation(1);
    a_paid_v1_address(&db, earlier, txid(1), 0).await;

    let (_logged, added) = tokio::sync::watch::channel(());
    let subscription = Subscription::starting_at(federation.clone(), 1, added);
    let waited =
        tokio::time::timeout(std::time::Duration::from_millis(200), subscription.next()).await;
    assert!(waited.is_err(), "nothing was announced since it was opened");
    // The deposit announced before the subscription was opened was never its to hand out.
    // It has its record all the same, from the first call on.
    assert!(record(&db, earlier).await.is_some());

    let later = operation(2);
    a_paid_v1_address(&db, later, txid(2), 1).await;
    let deposit = subscription.next().await.expect("a deposit");
    assert_eq!(deposit.id(), crate::OperationId::from_upstream(later));
}

/// A deposit found before a subscription was opened is not the subscription's to hand out,
/// and that holds when the federation rejects its claim and the module claims it again
/// afterwards. The later claim joins the record the deposit has, even if nothing had read
/// the first claim's announcement by the time the subscription was opened.
#[tokio::test(flavor = "multi_thread")]
async fn a_later_claim_of_a_deposit_found_before_a_subscription_is_not_handed_out() {
    let (db, federation) = a_federation();
    let rejected = operation(1);
    let paid = outpoint(3, 1);
    a_walletv2_claim(&db, rejected, paid, 0).await;

    let (_logged, added) = tokio::sync::watch::channel(());
    let subscription = Subscription::starting_at(federation.clone(), 1, added);
    assert_eq!(record(&db, rejected).await, None);

    let retried = operation(2);
    a_walletv2_claim(&db, retried, paid, 1).await;
    let found_after = operation(3);
    a_walletv2_claim(&db, found_after, outpoint(4, 0), 2).await;

    // The first deposit handed out is the one found after the subscription was opened.
    let deposit = subscription.next().await.expect("a deposit");
    assert_eq!(deposit.id(), crate::OperationId::from_upstream(found_after));
    assert!(record(&db, rejected).await.is_some());
    assert_eq!(record(&db, retried).await, None);
}

/// A call already waiting is woken by the announcement, not only answered by the next call.
#[cfg(feature = "v1-modules")]
#[tokio::test(start_paused = true)]
async fn a_waiting_subscription_is_woken_by_the_announcement() {
    let (db, federation) = a_federation();
    let (logged, added) = tokio::sync::watch::channel(());
    let subscription = Arc::new(Subscription::starting_at(federation.clone(), 0, added));

    let waiting = tokio::spawn({
        let subscription = subscription.clone();
        async move { subscription.next().await }
    });
    until_waiting(&subscription).await;
    // The clock is paused and only moves once every task is idle, so this sleep ends when
    // the call has walked the empty log and parked, however long that takes.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!waiting.is_finished());

    let id = operation(1);
    a_paid_v1_address(&db, id, txid(1), 0).await;
    logged.send_replace(());

    let deposit = tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
        .await
        .expect("the announcement wakes the wait")
        .expect("the task does not panic")
        .expect("a deposit");
    assert_eq!(deposit.id(), crate::OperationId::from_upstream(id));
}

/// A v1 address paid by two outputs of one transaction is announced once per output, under
/// the one operation and the one transaction. It is one deposit, handed out once.
#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn a_deposit_announced_twice_is_handed_out_once() {
    let (db, federation) = a_federation();
    let id = operation(1);
    a_paid_v1_address(&db, id, txid(1), 0).await;
    log(
        &db,
        1,
        v1::fixtures::announcement(id, txid(1), 30_000, LOGGED_AT + 1),
    )
    .await;
    let after = operation(2);
    a_paid_v1_address(&db, after, txid(2), 2).await;

    let (_logged, added) = tokio::sync::watch::channel(());
    let subscription = Subscription::starting_at(federation.clone(), 0, added);
    let first = subscription.next().await.expect("a deposit");
    assert_eq!(first.id(), crate::OperationId::from_upstream(id));
    // The second announcement of the same deposit is passed over for the one after it.
    let second = subscription.next().await.expect("a deposit");
    assert_eq!(second.id(), crate::OperationId::from_upstream(after));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_subscription_ends_when_the_federation_stops_running() {
    let (_db, federation) = a_federation();
    let (_logged, added) = tokio::sync::watch::channel(());
    let subscription = Arc::new(Subscription::starting_at(federation.clone(), 0, added));

    let waiting = tokio::spawn({
        let subscription = subscription.clone();
        async move { subscription.next().await }
    });
    until_waiting(&subscription).await;

    federation.set_status(FederationStatus::Closed);
    let err = tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
        .await
        .expect("the wait ends")
        .expect("the task does not panic")
        .expect_err("a closed federation has no next deposit");
    assert_eq!(err.code, ErrorCode::FederationClosed);
    // And it stays that way.
    let err = subscription.next().await.expect_err("still closed");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}
