use super::*;

#[test]
fn every_state_round_trips_through_its_persisted_form() {
    let reason = || "Done: or not".to_owned();
    for state in [
        MultispendDepositState::Created,
        MultispendDepositState::Accepted,
        MultispendDepositState::Done,
        MultispendDepositState::Failed { reason: reason() },
    ] {
        assert_eq!(MultispendDepositState::parse(&state.encode()), Some(state));
    }
    for state in [
        MultispendTransferState::Created,
        MultispendTransferState::Done,
        MultispendTransferState::Failed { reason: reason() },
    ] {
        assert_eq!(MultispendTransferState::parse(&state.encode()), Some(state));
    }
    for state in [
        MultispendSweepState::Created,
        MultispendSweepState::Accepted,
        MultispendSweepState::Done {
            amount: Amount::from_msats(200_000),
        },
        MultispendSweepState::Failed { reason: reason() },
    ] {
        assert_eq!(MultispendSweepState::parse(&state.encode()), Some(state));
    }
    assert_eq!(MultispendTransferState::parse(ACCEPTED), None);
    assert_eq!(MultispendSweepState::parse(DONE), None);
    assert_eq!(MultispendSweepState::parse("Done:many"), None);
}

#[test]
fn a_done_sweep_completes_its_details_with_what_it_moved() {
    let started = MultispendSweepDetails {
        amount: None,
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let json = serde_json::to_string(&SweepDetailsWire::from(&started)).expect("json");

    let failed = MultispendSweepState::Failed {
        reason: "refused".to_owned(),
    };
    assert!(!failed.completes_details());
    assert!(!MultispendSweepState::Accepted.completes_details());

    let done = MultispendSweepState::Done {
        amount: Amount::from_msats(300_000),
    };
    assert!(done.completes_details());
    let completed = done.completed_details(&json).expect("completes");
    let wire: SweepDetailsWire = serde_json::from_str(&completed).expect("json");
    let details = MultispendSweepDetails::try_from(wire).expect("decodes");
    assert_eq!(details.amount, Some(Amount::from_msats(300_000)));
    assert_eq!(details.created_at, started.created_at);
    // Completing it again changes nothing.
    assert_eq!(
        done.completed_details(&completed).expect("completes"),
        completed
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_that_completes_the_details_writes_them_before_it_is_handed_on() {
    use crate::db::{OperationRecordKey, federation_namespace, in_memory_root};

    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let id = UpstreamOperationId([2u8; 32]);
    let started = SweepDetailsWire {
        amount_msats: None,
        created_at_epoch_ms: 1,
    };
    let record = OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: crate::operation::kinds::MULTISPEND_SWEEP.to_owned(),
        module: "multi_sig_stability_pool".to_owned(),
        created_at: 1,
        details: serde_json::to_string(&started).expect("json"),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &record).await;
    dbtx.commit_tx().await;

    let done = MultispendSweepState::Done {
        amount: Amount::from_msats(300_000),
    };
    let states = futures::stream::iter(vec![Ok(MultispendSweepState::Accepted), Ok(done.clone())]);
    let mut stream = completing_details(Box::pin(states), db.clone(), id);
    let read = || async {
        let stored = db
            .begin_transaction_nc()
            .await
            .get_value(&OperationRecordKey(id))
            .await
            .expect("the record");
        serde_json::from_str::<SweepDetailsWire>(&stored.details)
            .expect("json")
            .amount_msats
    };

    let accepted = futures::StreamExt::next(&mut stream).await;
    assert_eq!(
        accepted.expect("a state").expect("ok"),
        MultispendSweepState::Accepted
    );
    assert_eq!(read().await, None);
    let ended = futures::StreamExt::next(&mut stream).await;
    assert_eq!(ended.expect("a state").expect("ok"), done);
    assert_eq!(read().await, Some(300_000));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persisted_final_state_needs_no_client() {
    use crate::db::{federation_namespace, in_memory_root};

    // A federation that is closed still reports how an operation ended once that is on its
    // record.
    let federation =
        FederationInner::detached(federation_namespace(&in_memory_root(), [1u8; 32]), false);
    let record = OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: crate::operation::kinds::MULTISPEND_SWEEP.to_owned(),
        module: "multi_sig_stability_pool".to_owned(),
        created_at: 0,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: Some(
            MultispendSweepState::Done {
                amount: Amount::from_msats(1),
            }
            .encode(),
        ),
    };
    let driver = MultispendSweepDriver::default();
    let state = driver
        .current(&federation, UpstreamOperationId([1u8; 32]), &record)
        .await
        .expect("read from the record");
    assert_eq!(
        state,
        MultispendSweepState::Done {
            amount: Amount::from_msats(1)
        }
    );

    let pending = OperationRecord {
        final_state: None,
        ..record
    };
    let err = driver
        .current(&federation, UpstreamOperationId([1u8; 32]), &pending)
        .await
        .expect_err("nothing can follow it");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operation_made_on_another_module_is_not_followed() {
    use crate::db::{federation_namespace, in_memory_root};

    let federation =
        FederationInner::detached(federation_namespace(&in_memory_root(), [1u8; 32]), true);
    let pending = |module: &str| OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: crate::operation::kinds::MULTISPEND_SWEEP.to_owned(),
        module: module.to_owned(),
        created_at: 0,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let driver = MultispendSweepDriver::default();

    let err = driver
        .current(
            &federation,
            UpstreamOperationId([1u8; 32]),
            &pending("another_multispend"),
        )
        .await
        .expect_err("not the stability pool's operation");
    assert_eq!(err.code, ErrorCode::NotSupported);
    assert!(
        err.message.contains("another_multispend"),
        "{}",
        err.message
    );

    // An operation of the stability pool gets past that, to the client this federation does
    // not have.
    let err = driver
        .current(
            &federation,
            UpstreamOperationId([1u8; 32]),
            &pending(MODULE_KIND),
        )
        .await
        .expect_err("no client to follow it with");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[test]
fn details_round_trip_through_their_persisted_form() {
    let account_id = "aa".repeat(32).parse().expect("a valid id");
    let transfer = MultispendTransferDetails {
        account_id,
        amount: Amount::from_msats(1_250_000),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let json = serde_json::to_string(&TransferDetailsWire::from(&transfer)).expect("json");
    let back: TransferDetailsWire = serde_json::from_str(&json).expect("json");
    assert_eq!(
        MultispendTransferDetails::try_from(back).expect("decodes"),
        transfer
    );

    let deposit = MultispendDepositDetails {
        account_id,
        amount: Amount::from_msats(10_000),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let wire = DepositDetailsWire::from(&deposit);
    assert_eq!(
        MultispendDepositDetails::try_from(wire).expect("decodes"),
        deposit
    );
}
