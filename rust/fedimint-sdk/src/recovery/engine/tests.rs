use fedimint_core::db::Database;

use super::*;
use crate::db::federation_namespace;
use crate::operation::kinds;
use crate::{Sdk, Storage};

/// A real, minimal instance backed by in-memory storage. `attempt_on_file` and
/// `prepare_open` read and write the root store through a genuine `SdkInner`, and
/// `SdkInner`'s own fields are private outside `crate::sdk`, so there is no cheaper way to
/// get one here than the public builder.
async fn detached_sdk() -> Sdk {
    Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens")
}

/// A federation with no client, whose own namespace sits inside `root`: the same
/// relationship an `SdkInner`'s root database and a federation's own database have in a
/// real instance.
fn detached_federation(root: &Database) -> Arc<FederationInner> {
    FederationInner::detached(federation_namespace(root, [1u8; 32]), true)
}

/// Plants an attempt's operation record directly, without going through
/// `record_recovery_attempt` or `record_final_state`, so a test can set up any final state
/// it wants, decodable or not.
async fn plant_operation_record(
    federation: &FederationInner,
    id: UpstreamOperationId,
    final_state: Option<String>,
) {
    let db = federation.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(
        &OperationRecordKey(id),
        &OperationRecord {
            schema_version: crate::operation::READABLE_STATE_SCHEMA,
            kind: kinds::RECOVERY.to_owned(),
            module: String::new(),
            created_at: 0,
            details: "{}".to_owned(),
            phase: None,
            cancel_requested_at: None,
            final_state,
        },
    )
    .await;
    dbtx.commit_tx().await;
}

#[test]
fn plan_pre_open_answers_the_three_fixed_cases() {
    assert_eq!(plan_pre_open(&AttemptOnFile::None), PreOpen::RecordMissing);
    assert_eq!(plan_pre_open(&AttemptOnFile::Running), PreOpen::Keep);
    assert_eq!(plan_pre_open(&AttemptOnFile::Done), PreOpen::Keep);
    assert_eq!(
        plan_pre_open(&AttemptOnFile::Failed {
            reason: "guardian gone".to_owned(),
        }),
        PreOpen::Mint
    );
    assert_eq!(
        plan_pre_open(&AttemptOnFile::Unknown {
            reason: "unknown variant".to_owned(),
        }),
        PreOpen::Keep
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn attempt_on_file_needs_a_root_record_before_it_reads_anything_else() {
    let sdk = detached_sdk().await;
    let federation = detached_federation(&sdk.inner().db);

    // No recovery record at all: this federation was never recovered.
    assert_eq!(
        attempt_on_file(sdk.inner(), &federation)
            .await
            .expect("read"),
        None
    );

    // A root record naming an attempt that crashed before its own operation record was
    // written.
    let attempt = UpstreamOperationId([1u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &federation.id, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");
    let (record, on_file) = attempt_on_file(sdk.inner(), &federation)
        .await
        .expect("read")
        .expect("a root record now exists");
    assert_eq!(record.attempt, attempt);
    assert_eq!(on_file, AttemptOnFile::None);
}

#[tokio::test(flavor = "multi_thread")]
async fn attempt_on_file_reads_the_operation_records_final_state() {
    let sdk = detached_sdk().await;
    let federation = detached_federation(&sdk.inner().db);
    let broken = r#"{"Paused":{}}"#.to_owned();
    let undecodable_reason = wire::decode_state(&broken)
        .expect_err("this build has no Paused variant")
        .message;

    let cases = [
        (1u8, None, AttemptOnFile::Running),
        (
            2u8,
            Some(wire::encode_state(&RecoveryState::Done).expect("encode")),
            AttemptOnFile::Done,
        ),
        (
            3u8,
            Some(
                wire::encode_state(&RecoveryState::Failed {
                    reason: "guardian gone".to_owned(),
                })
                .expect("encode"),
            ),
            AttemptOnFile::Failed {
                reason: "guardian gone".to_owned(),
            },
        ),
        (
            4u8,
            Some(broken),
            AttemptOnFile::Unknown {
                reason: undecodable_reason,
            },
        ),
    ];
    for (byte, final_state, expected) in cases {
        let attempt = UpstreamOperationId([byte; 32]);
        crate::db::write_recovery(&sdk.inner().db, &federation.id, &RecoveryRecord { attempt })
            .await
            .expect("write the root record");
        plant_operation_record(&federation, attempt, final_state).await;

        let (_, on_file) = attempt_on_file(sdk.inner(), &federation)
            .await
            .expect("read")
            .expect("a root record exists");
        assert_eq!(on_file, expected);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn prepare_open_records_a_missing_attempt_under_the_same_id() {
    let sdk = detached_sdk().await;
    let federation = detached_federation(&sdk.inner().db);
    let attempt = UpstreamOperationId([5u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &federation.id, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");

    let prepared = prepare_open(sdk.inner(), &federation)
        .await
        .expect("prepare")
        .expect("an attempt to open under");
    assert_eq!(prepared, attempt);

    let (record, on_file) = attempt_on_file(sdk.inner(), &federation)
        .await
        .expect("read")
        .expect("a root record");
    assert_eq!(record.attempt, attempt);
    assert_eq!(on_file, AttemptOnFile::Running);
}

#[tokio::test(flavor = "multi_thread")]
async fn prepare_open_keeps_a_running_attempt() {
    let sdk = detached_sdk().await;
    let federation = detached_federation(&sdk.inner().db);
    let attempt = UpstreamOperationId([6u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &federation.id, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");
    federation
        .record_recovery_attempt(attempt)
        .await
        .expect("record the attempt");

    let prepared = prepare_open(sdk.inner(), &federation)
        .await
        .expect("prepare")
        .expect("an attempt to open under");
    assert_eq!(prepared, attempt);
}

#[tokio::test(flavor = "multi_thread")]
async fn completing_a_closed_federation_leaves_the_attempt_for_the_next_open_to_settle() {
    let sdk = detached_sdk().await;
    // Closed, with no client: what the watcher finds when a close won the race against
    // the rescan's end.
    let federation =
        FederationInner::detached(federation_namespace(&sdk.inner().db, [1u8; 32]), false);
    let attempt = UpstreamOperationId([8u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &federation.id, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");
    plant_operation_record(&federation, attempt, None).await;

    complete(sdk.inner(), &federation, attempt).await;

    // No client to swap in means `finish` cannot settle this attempt either: it is left
    // exactly as it was, without a final state, for the next open's own catch-up branch to
    // settle once a client exists again.
    assert_eq!(federation.status(), FederationStatus::Closed);
    let record = read_attempt_record(&federation, attempt)
        .await
        .expect("the record survives");
    assert!(
        record.final_state.is_none(),
        "a closed federation's attempt is not concluded here"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_concluded_attempt_is_not_completed_a_second_time() {
    let sdk = detached_sdk().await;
    let federation = detached_federation(&sdk.inner().db);
    let attempt = UpstreamOperationId([9u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &federation.id, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");
    // What the watcher finds when `resume_recovery` held the lifecycle mutex while the
    // rescan ended and completed the attempt first.
    plant_operation_record(
        &federation,
        attempt,
        Some(wire::encode_state(&RecoveryState::Done).expect("encode")),
    )
    .await;
    let observed = federation.recovery_changed();

    complete(sdk.inner(), &federation, attempt).await;

    // A completion writes the ending and wakes the attempt's subscribers; a skipped one
    // does neither.
    assert!(
        !observed.has_changed().expect("the sender is alive"),
        "a second completion must leave the concluded attempt alone"
    );
    assert_eq!(federation.status(), FederationStatus::Running);
}

// Paused time: the durable write retries a failing commit a hundred times with a backoff of
// up to two seconds, and a paused clock skips those sleeps instead of waiting them out.
#[tokio::test(start_paused = true)]
async fn a_failed_done_write_keeps_the_federation_locked_until_a_later_one_lands() {
    let sdk = detached_sdk().await;
    let (db, commits) = crate::db::failing::failing_commits_db();
    let federation = detached_federation(&db);
    let attempt = UpstreamOperationId([10u8; 32]);
    plant_operation_record(&federation, attempt, None).await;
    // What the settle task has when its wait ends: the federation still locked, and the
    // settle claimed for the client installed right now.
    federation.set_status(FederationStatus::Recovering);
    let identity = federation
        .try_start_settle()
        .expect("nothing else is settling");
    let observed = federation.recovery_changed();

    commits.fail(true);
    conclude_settle(sdk.inner(), &federation, identity, attempt).await;
    commits.fail(false);

    assert_eq!(federation.status(), FederationStatus::Recovering);
    assert!(
        !observed.has_changed().expect("the sender is alive"),
        "subscribers must not be told of an ending that was never written"
    );
    let record = read_attempt_record(&federation, attempt)
        .await
        .expect("the record survives");
    assert!(record.final_state.is_none());

    // Settling again, as `resume_recovery` or the next open does, finishes the job.
    conclude_settle(sdk.inner(), &federation, identity, attempt).await;

    assert_eq!(federation.status(), FederationStatus::Running);
    let record = read_attempt_record(&federation, attempt)
        .await
        .expect("the record survives");
    let final_state = record.final_state.expect("the ending is written");
    assert_eq!(
        wire::decode_state(&final_state).expect("decode"),
        RecoveryState::Done
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn prepare_open_mints_a_new_attempt_after_a_failed_one() {
    let sdk = detached_sdk().await;
    let federation = detached_federation(&sdk.inner().db);
    let old_attempt = UpstreamOperationId([7u8; 32]);
    crate::db::write_recovery(
        &sdk.inner().db,
        &federation.id,
        &RecoveryRecord {
            attempt: old_attempt,
        },
    )
    .await
    .expect("write the root record");
    plant_operation_record(
        &federation,
        old_attempt,
        Some(
            wire::encode_state(&RecoveryState::Failed {
                reason: "guardian gone".to_owned(),
            })
            .expect("encode"),
        ),
    )
    .await;

    let new_attempt = prepare_open(sdk.inner(), &federation)
        .await
        .expect("prepare")
        .expect("a fresh attempt");
    assert_ne!(new_attempt, old_attempt);

    let root_record = crate::db::read_recovery(&sdk.inner().db, &federation.id)
        .await
        .expect("read")
        .expect("the root record now exists");
    assert_eq!(root_record.attempt, new_attempt);

    let (_, new_on_file) = attempt_on_file(sdk.inner(), &federation)
        .await
        .expect("read")
        .expect("a root record");
    assert_eq!(new_on_file, AttemptOnFile::Running);

    // The old attempt's own record is untouched: it still reads failed.
    let old_record = read_attempt_record(&federation, old_attempt)
        .await
        .expect("the old record survives");
    assert_eq!(
        wire::decode_state(&old_record.final_state.expect("a final state")).expect("decode"),
        RecoveryState::Failed {
            reason: "guardian gone".to_owned(),
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn prepare_open_keeps_an_unreadable_final_state_without_minting() {
    let sdk = detached_sdk().await;
    let federation = detached_federation(&sdk.inner().db);
    let old_attempt = UpstreamOperationId([8u8; 32]);
    let broken = r#"{"Paused":{}}"#.to_owned();
    crate::db::write_recovery(
        &sdk.inner().db,
        &federation.id,
        &RecoveryRecord {
            attempt: old_attempt,
        },
    )
    .await
    .expect("write the root record");
    plant_operation_record(&federation, old_attempt, Some(broken.clone())).await;

    let prepared = prepare_open(sdk.inner(), &federation)
        .await
        .expect("prepare")
        .expect("keeps the existing attempt");
    assert_eq!(prepared, old_attempt);

    let root_record = crate::db::read_recovery(&sdk.inner().db, &federation.id)
        .await
        .expect("read")
        .expect("the root record still exists");
    assert_eq!(root_record.attempt, old_attempt);

    let old_record = read_attempt_record(&federation, old_attempt)
        .await
        .expect("the old record survives");
    assert_eq!(old_record.final_state, Some(broken));
}

#[test]
fn aggregate_progress_of_nothing_reporting_is_none() {
    assert_eq!(aggregate_progress([]), None);
    assert_eq!(
        aggregate_progress([UpstreamRecoveryProgress {
            complete: 0,
            total: 0,
        }]),
        None,
        "total 0 is upstream's own encoding of a module that has not reported yet"
    );
}

#[test]
fn aggregate_progress_sums_the_modules_that_have_reported() {
    let sum = aggregate_progress([
        UpstreamRecoveryProgress {
            complete: 3,
            total: 10,
        },
        UpstreamRecoveryProgress {
            complete: 4,
            total: 5,
        },
    ]);
    assert_eq!(
        sum,
        Some(RecoveryProgress {
            complete: 7,
            total: 15
        })
    );
}

#[test]
fn aggregate_progress_waits_for_every_module_to_report() {
    let sum = aggregate_progress([
        UpstreamRecoveryProgress {
            complete: 2,
            total: 8,
        },
        UpstreamRecoveryProgress {
            complete: 0,
            total: 0,
        },
    ]);
    assert_eq!(
        sum, None,
        "a module that has not reported would make the total grow once it does"
    );
}

#[test]
fn aggregate_progress_saturates_rather_than_overflows() {
    let sum = aggregate_progress([
        UpstreamRecoveryProgress {
            complete: u32::MAX,
            total: u32::MAX,
        },
        UpstreamRecoveryProgress {
            complete: 1,
            total: 1,
        },
    ]);
    assert_eq!(
        sum,
        Some(RecoveryProgress {
            complete: u32::MAX,
            total: u32::MAX
        })
    );
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread")]
async fn complete_returns_promptly_after_shutdown_without_holding_lifecycle() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let federation = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&sdk.inner().db, [1u8; 32]),
        true,
    );
    let attempt = UpstreamOperationId([11u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &federation.id, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");
    plant_operation_record(&federation, attempt, None).await;
    let observed = federation.recovery_changed();

    // Closing storage while the detached federation still reports open ensures this test
    // exercises the `sdk.is_shut_down()` guard rather than only `!federation.is_open()`.
    sdk.shutdown().await.expect("shutdown succeeds");

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        complete(sdk.inner(), &federation, attempt),
    )
    .await
    .expect("complete must return rather than park on closed storage");
    assert!(
        !observed.has_changed().expect("the sender is alive"),
        "complete must not touch recovery state after shutdown"
    );
    assert!(
        sdk.inner().lifecycle.try_lock().is_ok(),
        "complete must not remain parked holding sdk.lifecycle"
    );
    sdk.shutdown()
        .await
        .expect("shutdown remains idempotent after complete returns");
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread")]
async fn conclude_settle_returns_promptly_after_shutdown_without_holding_lifecycle() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let federation = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&sdk.inner().db, [1u8; 32]),
        true,
    );
    federation.set_status(FederationStatus::Recovering);
    let identity = federation
        .try_start_settle()
        .expect("nothing else is settling");
    let attempt = UpstreamOperationId([12u8; 32]);
    plant_operation_record(&federation, attempt, None).await;
    let observed = federation.recovery_changed();

    sdk.shutdown().await.expect("shutdown succeeds");

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        conclude_settle(sdk.inner(), &federation, identity, attempt),
    )
    .await
    .expect("conclude_settle must return rather than park on closed storage");
    assert!(
        !observed.has_changed().expect("the sender is alive"),
        "conclude_settle must not touch recovery state after shutdown"
    );
    assert!(
        sdk.inner().lifecycle.try_lock().is_ok(),
        "conclude_settle must not remain parked holding sdk.lifecycle"
    );
    sdk.shutdown()
        .await
        .expect("shutdown remains idempotent after conclude_settle returns");
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread")]
async fn record_attempt_failed_returns_promptly_after_shutdown() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let federation = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&sdk.inner().db, [1u8; 32]),
        true,
    );
    let attempt = UpstreamOperationId([13u8; 32]);
    plant_operation_record(&federation, attempt, None).await;
    let observed = federation.recovery_changed();

    sdk.shutdown().await.expect("shutdown succeeds");

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        record_attempt_failed(&federation, attempt, "boom".to_owned()),
    )
    .await
    .expect("record_attempt_failed must return rather than park on closed storage");
    assert!(
        !observed.has_changed().expect("the sender is alive"),
        "record_attempt_failed must not publish a change after shutdown"
    );
}

#[cfg(not(target_family = "wasm"))]
#[tokio::test(flavor = "multi_thread")]
async fn record_attempt_failed_returns_promptly_after_shutdown_and_sdk_drop() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let federation = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&sdk.inner().db, [1u8; 32]),
        true,
    );
    let attempt = UpstreamOperationId([14u8; 32]);
    plant_operation_record(&federation, attempt, None).await;
    let observed = federation.recovery_changed();

    // Mirror what `Sdk::shutdown` does for a registered federation: close storage, mark the
    // federation closed, and drop the last `Sdk` handle so `until_shut_down` has no receiver.
    sdk.shutdown().await.expect("shutdown succeeds");
    federation.set_status(FederationStatus::Closed);
    drop(sdk);

    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        record_attempt_failed(&federation, attempt, "boom".to_owned()),
    )
    .await
    .expect("record_attempt_failed must return even after the last Sdk handle is dropped");
    assert!(
        !observed.has_changed().expect("the sender is alive"),
        "record_attempt_failed must not publish a change after shutdown"
    );
}
