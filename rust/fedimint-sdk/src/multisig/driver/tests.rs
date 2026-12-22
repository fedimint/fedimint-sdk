use super::*;

#[test]
fn every_state_round_trips_through_its_persisted_form() {
    let reason = || "Done: or not".to_owned();
    for state in [
        MultisigDepositState::Created,
        MultisigDepositState::Accepted,
        MultisigDepositState::Done,
        MultisigDepositState::Failed { reason: reason() },
    ] {
        assert_eq!(MultisigDepositState::parse(&state.encode()), Some(state));
    }
    for state in [
        MultisigTransferState::Created,
        MultisigTransferState::Done,
        MultisigTransferState::Failed { reason: reason() },
    ] {
        assert_eq!(MultisigTransferState::parse(&state.encode()), Some(state));
    }
    for state in [
        MultisigSweepState::Created,
        MultisigSweepState::Accepted,
        MultisigSweepState::Done {
            amount: Amount::from_msats(200_000),
        },
        MultisigSweepState::Failed { reason: reason() },
    ] {
        assert_eq!(MultisigSweepState::parse(&state.encode()), Some(state));
    }
    assert_eq!(MultisigTransferState::parse(ACCEPTED), None);
    assert_eq!(MultisigSweepState::parse(DONE), None);
    assert_eq!(MultisigSweepState::parse("Done:many"), None);
}

#[test]
fn a_done_sweep_completes_its_details_with_what_it_moved() {
    let started = MultisigSweepDetails {
        amount: None,
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let json = serde_json::to_string(&SweepDetailsWire::from(&started)).expect("json");

    let failed = MultisigSweepState::Failed {
        reason: "refused".to_owned(),
    };
    assert!(!failed.completes_details());
    assert!(!MultisigSweepState::Accepted.completes_details());

    let done = MultisigSweepState::Done {
        amount: Amount::from_msats(300_000),
    };
    assert!(done.completes_details());
    let completed = done.completed_details(&json).expect("completes");
    let wire: SweepDetailsWire = serde_json::from_str(&completed).expect("json");
    let details = MultisigSweepDetails::try_from(wire).expect("decodes");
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
        kind: crate::operation::kinds::MULTISIG_SWEEP.to_owned(),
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

    let done = MultisigSweepState::Done {
        amount: Amount::from_msats(300_000),
    };
    let states = futures::stream::iter(vec![Ok(MultisigSweepState::Accepted), Ok(done.clone())]);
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
        MultisigSweepState::Accepted
    );
    assert_eq!(read().await, None);
    let ended = futures::StreamExt::next(&mut stream).await;
    assert_eq!(ended.expect("a state").expect("ok"), done);
    assert_eq!(read().await, Some(300_000));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_persisted_final_state_needs_no_backend() {
    use crate::db::{federation_namespace, in_memory_root};

    // A build without the backend, or a federation that is closed, still reports how an
    // operation ended once that is on its record.
    let federation =
        FederationInner::detached(federation_namespace(&in_memory_root(), [1u8; 32]), false);
    let record = OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: crate::operation::kinds::MULTISIG_SWEEP.to_owned(),
        module: "multi_sig_stability_pool".to_owned(),
        created_at: 0,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: Some(
            MultisigSweepState::Done {
                amount: Amount::from_msats(1),
            }
            .encode(),
        ),
    };
    let driver = MultisigSweepDriver::default();
    let state = driver
        .current(&federation, UpstreamOperationId([1u8; 32]), &record)
        .await
        .expect("read from the record");
    assert_eq!(
        state,
        MultisigSweepState::Done {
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
    assert_eq!(err.code, ErrorCode::NotSupported);
}

#[cfg(feature = "extension-api")]
#[tokio::test(flavor = "multi_thread")]
async fn an_operation_another_kind_of_backend_made_is_not_followed() {
    use std::sync::Arc;

    use crate::db::{federation_namespace, in_memory_root};
    use crate::multisig::UnreachableBackend;

    struct Backing;

    impl crate::Extension for Backing {
        fn multisig(&self) -> Option<Arc<dyn MultisigBackend>> {
            Some(Arc::new(UnreachableBackend))
        }
    }

    let sdk = crate::Sdk::builder()
        .storage(crate::Storage::in_memory())
        .extension(Arc::new(Backing))
        .build()
        .await
        .expect("an instance opens");
    let federation = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&in_memory_root(), [1u8; 32]),
        true,
    );
    federation.set_module_kinds(&[UnreachableBackend::MODULE.to_owned()]);
    let pending = |module: &str| OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: crate::operation::kinds::MULTISIG_SWEEP.to_owned(),
        module: module.to_owned(),
        created_at: 0,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let driver = MultisigSweepDriver::default();

    let err = driver
        .current(
            &federation,
            UpstreamOperationId([1u8; 32]),
            &pending("another_multisig"),
        )
        .await
        .expect_err("not this backend's operation");
    assert_eq!(err.code, ErrorCode::NotSupported);
    assert!(err.message.contains("another_multisig"), "{}", err.message);

    // An operation of the backend's own module gets past that, to the client this federation
    // does not have.
    let err = driver
        .current(
            &federation,
            UpstreamOperationId([1u8; 32]),
            &pending(UnreachableBackend::MODULE),
        )
        .await
        .expect_err("no client to follow it with");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[test]
fn details_round_trip_through_their_persisted_form() {
    let account_id = "aa".repeat(32).parse().expect("a valid id");
    let transfer = MultisigTransferDetails {
        account_id,
        amount: MultisigAmount::Fiat {
            minor_units: 1_250,
            currency: "EUR".to_owned(),
        },
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let json = serde_json::to_string(&TransferDetailsWire::from(&transfer)).expect("json");
    let back: TransferDetailsWire = serde_json::from_str(&json).expect("json");
    assert_eq!(
        MultisigTransferDetails::try_from(back).expect("decodes"),
        transfer
    );

    let deposit = MultisigDepositDetails {
        account_id,
        amount: Amount::from_msats(10_000),
        created_at: Timestamp::from_epoch_millis(1_700_000_000_000),
    };
    let wire = DepositDetailsWire::from(&deposit);
    assert_eq!(
        MultisigDepositDetails::try_from(wire).expect("decodes"),
        deposit
    );
}
