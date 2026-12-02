use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;

use super::*;
use crate::operation::OperationInner;

/// A detached federation over a fresh in-memory namespace, the way this driver's tests
/// exercise it: no client, so the driver's promise to never touch one is load-bearing.
fn detached_federation() -> Arc<FederationInner> {
    FederationInner::detached(
        crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]),
        true,
    )
}

/// Reads back the record an attempt was written under, the way a driver reloads it.
async fn record_of(federation: &FederationInner, id: OperationId) -> OperationRecord {
    let db = federation.db();
    let mut dbtx = db.begin_transaction_nc().await;
    dbtx.get_value(&OperationRecordKey(id))
        .await
        .expect("the attempt was recorded")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_attempt_reads_running() {
    let federation = detached_federation();
    let id = OperationId([1u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    let record = record_of(&federation, id).await;
    let state = RecoveryDriver
        .current(&federation, id, &record)
        .await
        .expect("current");
    assert_eq!(state, RecoveryState::Running { progress: None });
}

#[tokio::test(flavor = "multi_thread")]
async fn current_reads_the_federations_published_progress_for_this_attempt_only() {
    let federation = detached_federation();
    let id = OperationId([10u8; 32]);
    let other_id = OperationId([11u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    let record = record_of(&federation, id).await;

    // Nothing published yet: the same `Running { progress: None }` a fresh attempt reads.
    assert_eq!(
        RecoveryDriver
            .current(&federation, id, &record)
            .await
            .expect("current"),
        RecoveryState::Running { progress: None }
    );

    let progress = RecoveryProgress {
        complete: 4,
        total: 9,
    };
    federation.publish_recovery_progress(id, progress);
    assert_eq!(
        RecoveryDriver
            .current(&federation, id, &record)
            .await
            .expect("current"),
        RecoveryState::Running {
            progress: Some(progress)
        }
    );

    // Another attempt's own `current` never reads this attempt's published progress.
    assert_eq!(
        RecoveryDriver
            .current(&federation, other_id, &record)
            .await
            .expect("current"),
        RecoveryState::Running { progress: None }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_ending_reads_back() {
    for ending in [
        RecoveryState::Done,
        RecoveryState::Failed {
            reason: "guardian went away".to_owned(),
        },
    ] {
        let federation = detached_federation();
        let id = OperationId([2u8; 32]);
        federation
            .record_recovery_attempt(id)
            .await
            .expect("record the attempt");
        let record = record_of(&federation, id).await;
        let inner = Arc::new(OperationInner {
            federation: federation.clone(),
            id,
            record,
        });
        let encoded = RecoveryDriver.encode_state(&ending).expect("encode");
        inner
            .record_final_state(encoded)
            .await
            .expect("record final state");
        let record = record_of(&federation, id).await;
        let state = RecoveryDriver
            .current(&federation, id, &record)
            .await
            .expect("current");
        assert_eq!(state, ending);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_yields_running_then_the_ending_when_it_is_recorded() {
    let federation = detached_federation();
    let id = OperationId([3u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    let record = record_of(&federation, id).await;
    let mut stream = RecoveryDriver
        .subscribe(&federation, id, &record)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.expect("first item").expect("ok"),
        RecoveryState::Running { progress: None }
    );

    let ending = RecoveryState::Failed {
        reason: "guardian went away".to_owned(),
    };
    let inner = Arc::new(OperationInner {
        federation: federation.clone(),
        id,
        record: record_of(&federation, id).await,
    });
    let encoded = RecoveryDriver.encode_state(&ending).expect("encode");
    inner
        .record_final_state(encoded)
        .await
        .expect("record final state");
    federation.bump_recovery();

    assert_eq!(
        stream.next().await.expect("second item").expect("ok"),
        ending
    );
    assert!(stream.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ending_recorded_between_the_read_and_the_subscription_is_not_missed() {
    let federation = detached_federation();
    let id = OperationId([9u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    // The caller's snapshot says the attempt is running.
    let stale = record_of(&federation, id).await;

    // The ending lands, and is bumped, before the subscription exists.
    let inner = Arc::new(OperationInner {
        federation: federation.clone(),
        id,
        record: stale.clone(),
    });
    let encoded = RecoveryDriver
        .encode_state(&RecoveryState::Done)
        .expect("encode");
    inner
        .record_final_state(encoded)
        .await
        .expect("record final state");
    federation.bump_recovery();

    let mut stream = RecoveryDriver
        .subscribe(&federation, id, &stale)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.expect("first item").expect("ok"),
        RecoveryState::Done
    );
    assert!(stream.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscription_to_a_finished_attempt_yields_only_the_ending() {
    let federation = detached_federation();
    let id = OperationId([4u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    let record = record_of(&federation, id).await;
    let inner = Arc::new(OperationInner {
        federation: federation.clone(),
        id,
        record,
    });
    let encoded = RecoveryDriver
        .encode_state(&RecoveryState::Done)
        .expect("encode");
    inner
        .record_final_state(encoded)
        .await
        .expect("record final state");

    let record = record_of(&federation, id).await;
    let mut stream = RecoveryDriver
        .subscribe(&federation, id, &record)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.expect("first item").expect("ok"),
        RecoveryState::Done
    );
    assert!(stream.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bump_with_nothing_recorded_yields_nothing() {
    let federation = detached_federation();
    let id = OperationId([5u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    let record = record_of(&federation, id).await;
    let mut stream = RecoveryDriver
        .subscribe(&federation, id, &record)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.expect("first item").expect("ok"),
        RecoveryState::Running { progress: None }
    );

    federation.bump_recovery();
    let pending = tokio::time::timeout(Duration::from_millis(50), stream.next()).await;
    assert!(pending.is_err(), "the stream must still be waiting");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_published_progress_wakes_the_subscription_and_it_still_ends_on_a_final_state() {
    let federation = detached_federation();
    let id = OperationId([12u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    let record = record_of(&federation, id).await;
    let mut stream = RecoveryDriver
        .subscribe(&federation, id, &record)
        .await
        .expect("subscribe");
    assert_eq!(
        stream.next().await.expect("first item").expect("ok"),
        RecoveryState::Running { progress: None }
    );

    let progress = RecoveryProgress {
        complete: 1,
        total: 4,
    };
    federation.publish_recovery_progress(id, progress);
    assert_eq!(
        stream.next().await.expect("second item").expect("ok"),
        RecoveryState::Running {
            progress: Some(progress)
        }
    );

    let inner = Arc::new(OperationInner {
        federation: federation.clone(),
        id,
        record: record_of(&federation, id).await,
    });
    let encoded = RecoveryDriver
        .encode_state(&RecoveryState::Done)
        .expect("encode");
    inner
        .record_final_state(encoded)
        .await
        .expect("record final state");
    federation.bump_recovery();

    assert_eq!(
        stream.next().await.expect("third item").expect("ok"),
        RecoveryState::Done
    );
    assert!(stream.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn as_recovery_hands_back_a_typed_handle() {
    let federation = detached_federation();
    let id = OperationId([6u8; 32]);
    federation
        .record_recovery_attempt(id)
        .await
        .expect("record the attempt");
    let any = federation
        .operation(id)
        .await
        .expect("lookup")
        .expect("the attempt was recorded");
    let typed = any.as_recovery().expect("this build reads recovery");
    assert_eq!(
        typed.state().await.expect("state"),
        RecoveryState::Running { progress: None }
    );
}
