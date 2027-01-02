use std::sync::{Arc, Weak};

use fedimint_client::oplog::OperationLog;
use fedimint_core::PeerId;
use fedimint_core::config::FederationId as UpstreamFederationId;
use fedimint_core::core::OperationId as UpstreamOperationId;
use fedimint_core::db::Database;
use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
use fedimint_core::db::mem_impl::MemDatabase;
use fedimint_core::module::registry::ModuleDecoderRegistry;
use fedimint_core::util::SafeUrl;

use crate::db::{
    FederationRecord, OperationRecord, OperationRecordKey, StoredCapabilities, StoredNetwork,
    StoredStatus, federation_namespace, in_memory_root,
};
use crate::operation::{READABLE_STATE_SCHEMA, kinds};
use crate::{ErrorCode, FederationStatus};

use super::*;

/// Writes an operation log entry the way the client itself does, so that the reconciliation
/// path is exercised against a real entry rather than a stand-in.
async fn write_log_entry(
    db: &Database,
    id: UpstreamOperationId,
    module_kind: &str,
    meta: serde_json::Value,
) {
    let mut dbtx = db.begin_transaction().await;
    OperationLog::new(db.clone())
        .add_operation_log_entry_dbtx(&mut dbtx.to_ref_nc(), id, module_kind, meta)
        .await;
    dbtx.commit_tx().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_id_is_not_an_error() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    assert!(
        federation
            .operation(UpstreamOperationId([9u8; 32]))
            .await
            .expect("a missing operation is a normal answer")
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_log_entry_with_no_record_is_backfilled_when_it_is_looked_up() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([9u8; 32]);
    // The crash window: the module committed its entry, the SDK never wrote its record. No
    // backfiller in this build claims `unclaimed_module`, which is the case this test wants.
    write_log_entry(
        &db,
        id,
        "unclaimed_module",
        serde_json::json!({"kept": true}),
    )
    .await;

    let any = federation
        .operation(id)
        .await
        .expect("lookup")
        .expect("an entry the SDK never recorded is still a real operation");
    // Nothing claimed it, so it is honestly reported as a kind this build cannot place.
    assert_eq!(any.kind(), crate::OperationKind::Unknown);
    assert_eq!(any.raw_kind().module.as_deref(), Some("unclaimed_module"));

    // And the record is now there, so the next lookup does not have to rebuild it.
    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("the backfill was committed");
    assert_eq!(record.module, "unclaimed_module");
    assert!(record.created_at > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn reconciliation_gives_a_claimed_entry_its_real_kind() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([9u8; 32]);
    write_log_entry(&db, id, "probe_module", serde_json::json!({"kept": true})).await;

    federation.reconcile_operations().await.expect("reconcile");

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("the backfill was committed");
    assert_eq!(record.kind, kinds::ECASH_SEND);
    assert_eq!(record.details, r#"{"kept":true}"#);
    assert_eq!(record.phase, Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn reconciliation_upgrades_a_record_a_later_build_can_place() {
    use futures::StreamExt;

    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let id = UpstreamOperationId([9u8; 32]);
    write_log_entry(&db, id, "probe_module", serde_json::json!({"kept": true})).await;

    // Exactly what a build with no backfiller for this module wrote: the module kind
    // verbatim as the tag, which reads back as a kind that build could not place.
    let earlier = crate::db::OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: "probe_module".to_owned(),
        module: "probe_module".to_owned(),
        created_at: 1,
        details: r#"{"kept":true}"#.to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    assert_eq!(
        crate::operation::kind_of_tag(&earlier.kind),
        crate::OperationKind::Unknown
    );
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &earlier).await;
    // The index entry a real write through `write_record` would also have left, dated the
    // same `created_at: 1` the earlier build guessed: the actual chronological log entry
    // above was written just now, so reconciliation's own reading of `created_at` disagrees
    // with it, and this is what would otherwise leak as a stale index row.
    dbtx.insert_entry(
        &crate::db::OperationIndexKey {
            created_at: earlier.created_at,
            id,
        },
        &(),
    )
    .await;
    dbtx.commit_tx().await;

    // This build does know the module, so reconciliation offers the record to the
    // backfillers again and replaces the earlier reading rather than leaving it.
    let later = FederationInner::detached(db.clone(), true);
    later.reconcile_operations().await.expect("reconcile");

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    assert_eq!(record.kind, kinds::ECASH_SEND);
    assert_ne!(record.created_at, earlier.created_at);

    // The stale index entry from the earlier `created_at` is gone rather than left behind
    // beside the new one.
    let indexed: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&crate::db::OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    assert_eq!(indexed, vec![(record.created_at, id)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn reconciliation_leaves_an_unrecognised_facade_tag_alone() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([9u8; 32]);
    // A log entry has to exist or reconciliation never visits this id at all; the module is
    // deliberately one no backfiller in this build claims, so a claim can never be the
    // reason the record below survives.
    write_log_entry(&db, id, "mint", serde_json::json!({"kept": true})).await;

    // What a newer build's facade wrote: a real kind tag this build does not recognise, over
    // a module this build also has no backfiller for. It is not the placeholder shape
    // (`kind == module` is false here), which is the only thing that tells the two apart.
    let newer = crate::db::OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: "future_send".to_owned(),
        module: "mint".to_owned(),
        created_at: 1,
        details: r#"{"kept":true}"#.to_owned(),
        phase: Some(3),
        cancel_requested_at: Some(9),
        final_state: Some("done".to_owned()),
    };
    assert_eq!(
        crate::operation::kind_of_tag(&newer.kind),
        crate::OperationKind::Unknown
    );
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &newer).await;
    dbtx.commit_tx().await;

    federation.reconcile_operations().await.expect("reconcile");

    let mut dbtx = db.begin_transaction_nc().await;
    let after = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    // Untouched: only the placeholder shape is ever offered to the backfillers again, and a
    // tag this build cannot place is not the same thing — rewriting it would have lost
    // everything below that the log entry alone does not carry.
    assert_eq!(after.kind, "future_send");
    assert_eq!(after.cancel_requested_at, Some(9));
    assert_eq!(after.phase, Some(3));
    assert_eq!(after.final_state.as_deref(), Some("done"));
}

#[tokio::test(flavor = "multi_thread")]
async fn reconciliation_of_a_still_unclaimed_module_writes_nothing_the_second_time() {
    use futures::StreamExt;

    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([9u8; 32]);
    // No backfiller in this build claims `unclaimed_module`, so the placeholder the first
    // pass writes is already the best this build can ever do for it: a second pass rebuilds
    // the exact same value rather than something new to write.
    write_log_entry(
        &db,
        id,
        "unclaimed_module",
        serde_json::json!({"kept": true}),
    )
    .await;
    federation
        .reconcile_operations()
        .await
        .expect("first reconcile");

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    let indexed: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&crate::db::OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    drop(dbtx);

    federation
        .reconcile_operations()
        .await
        .expect("second reconcile");

    let mut dbtx = db.begin_transaction_nc().await;
    let after = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    let indexed_after: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&crate::db::OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    // Byte-for-byte the same as after the first pass, index included: the second pass found
    // nothing worth writing back.
    assert_eq!(after, record);
    assert_eq!(indexed_after, indexed);
}

#[tokio::test(flavor = "multi_thread")]
async fn reconciliation_leaves_a_record_the_sdk_wrote_alone() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([9u8; 32]);
    write_log_entry(&db, id, "probe_module", serde_json::json!({"kept": true})).await;
    federation
        .reconcile_operations()
        .await
        .expect("first reconcile");

    let mut dbtx = db.begin_transaction().await;
    let mut record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    record.cancel_requested_at = Some(7);
    dbtx.insert_entry(&OperationRecordKey(id), &record).await;
    dbtx.commit_tx().await;

    federation
        .reconcile_operations()
        .await
        .expect("second reconcile");

    let mut dbtx = db.begin_transaction_nc().await;
    let after = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    // A record this build can place is never rewritten, so nothing it accumulated is lost.
    assert_eq!(after.cancel_requested_at, Some(7));
}

fn closed_federation(capabilities: StoredCapabilities) -> Arc<FederationInner> {
    let id = UpstreamFederationId::dummy();
    let root = Database::new(MemDatabase::new(), ModuleDecoderRegistry::default());
    let record = FederationRecord {
        invite: fedimint_core::invite_code::InviteCode::new(
            SafeUrl::parse("wss://guardian.example:5000").expect("a valid url"),
            PeerId::from(0),
            id,
            None,
        ),
        network: StoredNetwork::Regtest,
        status: StoredStatus::Closed,
        capabilities,
        generation: Some(1),
        name: Some("Test Federation".to_owned()),
    };
    Arc::new(FederationInner::new(
        id,
        Weak::new(),
        root.with_prefix(crate::db::federation_prefix(&id).to_vec()),
        record,
        std::collections::BTreeMap::new(),
        FederationStatus::Closed,
        None,
    ))
}

fn everything() -> StoredCapabilities {
    StoredCapabilities {
        ecash: true,
        lightning: true,
        onchain: true,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_federation_refuses_every_fallible_call() {
    let federation = Federation::new(closed_federation(everything()));
    let err = federation
        .balance()
        .await
        .expect_err("a closed federation refuses");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[test]
fn a_closed_federation_still_describes_itself() {
    // A history screen has to be able to label rows with a federation that was
    // closed underneath it, so none of these may fail or go blank.
    let federation = Federation::new(closed_federation(everything()));
    assert_eq!(federation.name().as_deref(), Some("Test Federation"));
    assert_eq!(federation.network(), crate::Network::Regtest);
    assert_eq!(
        federation.capabilities(),
        crate::Capabilities {
            ecash: true,
            lightning: true,
            onchain: true,
            #[cfg(feature = "multisig")]
            multisig: false,
        }
    );
    assert_eq!(
        federation.id(),
        crate::FederationId::from_upstream(UpstreamFederationId::dummy())
    );
    // The invite code renders, and renders redacted.
    assert_eq!(
        format!("{:?}", federation.invite_code()),
        "InviteCode(<redacted>)"
    );
}

#[test]
fn facade_accessors_answer_for_the_module_set_not_for_the_state() {
    // `None` means "this federation has no mint module", so a closed federation
    // that has one must still hand out the facade; the failure belongs on the
    // facade's own calls.
    let federation = Federation::new(closed_federation(everything()));
    assert!(federation.ecash().is_some());
    assert!(federation.lightning().is_some());
    assert!(federation.onchain().is_some());

    let mint_only = Federation::new(closed_federation(StoredCapabilities {
        ecash: true,
        lightning: false,
        onchain: false,
    }));
    assert!(mint_only.ecash().is_some());
    assert!(mint_only.lightning().is_none());
    assert!(mint_only.onchain().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_federation_still_hands_out_a_balance_subscriber() {
    // The error belongs where a caller can act on it rather than being
    // swallowed by an accessor that cannot return one.
    let federation = Federation::new(closed_federation(everything()));
    let mut updates = federation.balance_updates();
    let err = updates
        .next()
        .await
        .expect_err("the first call reports the closure");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovering_federation_refuses_only_fund_touching_calls() {
    let inner = closed_federation(everything());
    inner.set_status(FederationStatus::Recovering);
    // Without a client there is nothing to hand out either way, but the
    // recovery lock has to be reported as itself rather than as a closure.
    let err = inner
        .client(true)
        .await
        .expect_err("a recovery-locked federation refuses fund-touching work");
    assert_eq!(err.code, ErrorCode::Recovering);
}

#[test]
fn a_detached_federation_answers_from_its_record_and_its_namespace() {
    let root = in_memory_root();
    let db = federation_namespace(&root, [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    // The namespace is the one the client would have been handed, so the SDK's records and
    // the client's operation log share a keyspace.
    assert!(federation.db().is_global());
    assert!(federation.ensure_open().is_ok());

    let closed = FederationInner::detached(db, false);
    let err = closed
        .ensure_open()
        .expect_err("a closed federation refuses every fallible call");
    assert_eq!(err.code, crate::ErrorCode::FederationClosed);
}

#[test]
fn a_federation_that_is_not_running_refuses_every_fallible_call() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);

    // A stored row that is not `Open` is refused whatever the live status says. `Joining` is
    // the one that is easy to read as open and is not: it is an interrupted join whose
    // namespace the next build wipes and redoes from the invite.
    for stored in [
        StoredStatus::Joining,
        StoredStatus::Closed,
        StoredStatus::Forgetting,
    ] {
        let federation = FederationInner::detached(db.clone(), true);
        let mut record = federation.record();
        record.status = stored;
        federation.set_record(record);
        assert_eq!(
            federation
                .ensure_open()
                .expect_err("only an open row is open")
                .code,
            crate::ErrorCode::FederationClosed,
            "{stored:?}"
        );
    }

    // And an `Open` row is still refused once the running federation is not. Quarantine is
    // the case that matters: the storage is intact, so the row never changes, and the
    // contract says every subsequent fallible call on a quarantined federation fails.
    let federation = FederationInner::detached(db, true);
    federation.set_status(FederationStatus::Quarantined {
        diagnostic: crate::Diagnostic::new(
            crate::ErrorCode::FederationUnreachable,
            "no guardian answered",
        ),
    });
    assert_eq!(
        federation
            .ensure_open()
            .expect_err("a quarantined federation is not usable")
            .code,
        crate::ErrorCode::FederationClosed
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn creating_an_operation_writes_its_record_and_its_index_entry() {
    use futures::StreamExt;

    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([5u8; 32]);
    federation
        .create_operation(
            id,
            kinds::ECASH_SEND,
            "mint",
            &serde_json::json!({"notes": "…"}),
            Arc::new(crate::operation::ProbeEcashSendDriver)
                as Arc<dyn crate::operation::Driver<crate::EcashSendState>>,
        )
        .await
        .expect("create");

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    assert_eq!(record.kind, kinds::ECASH_SEND);
    assert_eq!(record.module, "mint");
    assert_eq!(
        record.schema_version,
        crate::operation::READABLE_STATE_SCHEMA
    );
    assert_eq!(record.final_state, None);

    let indexed: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&crate::db::OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    assert_eq!(indexed, vec![(record.created_at, id)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn create_operation_never_overwrites_an_existing_record() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([5u8; 32]);

    // Something real is already recorded at this id — not the placeholder shape, so it is
    // not a guess reconciliation could have raced this call to write. An id the client
    // itself mints fresh for every real call, so this can only mean another write already
    // won a race against the one below, and it must be left exactly as it is.
    let existing = crate::db::OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: kinds::ECASH_SEND.to_owned(),
        module: "mint".to_owned(),
        created_at: 1,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &existing).await;
    dbtx.commit_tx().await;

    federation
        .create_operation(
            id,
            kinds::ECASH_SEND,
            "mint",
            &serde_json::json!({"different": true}),
            Arc::new(crate::operation::ProbeEcashSendDriver)
                as Arc<dyn crate::operation::Driver<crate::EcashSendState>>,
        )
        .await
        .expect("create");

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    // The existing record won, not the one this call tried to write.
    assert_eq!(record.details, "{}");
}

#[tokio::test(flavor = "multi_thread")]
async fn create_operation_overwrites_an_unclaimed_placeholder() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([5u8; 32]);

    // Exactly the shape reconciliation could have raced this call to write: the module kind
    // copied verbatim as the tag, guessed from the client's own log entry alone, with the
    // index entry a real write through `write_record` would also have left.
    let placeholder = crate::db::OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: "mint".to_owned(),
        module: "mint".to_owned(),
        created_at: 1,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &placeholder)
        .await;
    dbtx.insert_entry(
        &crate::db::OperationIndexKey {
            created_at: placeholder.created_at,
            id,
        },
        &(),
    )
    .await;
    dbtx.commit_tx().await;

    let operation = federation
        .create_operation(
            id,
            kinds::ECASH_SEND,
            "mint",
            &serde_json::json!({"real": true}),
            Arc::new(crate::operation::ProbeEcashSendDriver)
                as Arc<dyn crate::operation::Driver<crate::EcashSendState>>,
        )
        .await
        .expect("create");

    // The handle already carries what was actually written, not the placeholder it replaced.
    assert_eq!(operation.inner().record.kind, kinds::ECASH_SEND);

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("record");
    assert_eq!(record.kind, kinds::ECASH_SEND);
    assert_ne!(record.created_at, placeholder.created_at);

    // The placeholder's index entry is gone; only the fresh one is left.
    let indexed: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&crate::db::OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    assert_eq!(indexed, vec![(record.created_at, id)]);
}

/// A stand-in `ONCHAIN_RECEIVE` details record of a deposit to `address`, in exactly the
/// shape `onchain::wire::OnchainReceiveDetailsWire` serialises: this module cannot name that
/// type itself, so the JSON is built by hand from its documented field names instead.
fn onchain_receive_details(address: &str) -> serde_json::Value {
    serde_json::json!({
        "address": address,
        "txid": "11".repeat(32),
        "gross_deposited_sats": 70_000u64,
        "fee_msats": null,
        "fee_breakdown": null,
        "net_credit_msats": null,
        "created_at": 1_700_000_000_000u64,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn has_seen_unclaimed_deposit_tracks_the_final_state() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([8u8; 32]);
    federation
        .create_operation(
            id,
            kinds::ONCHAIN_RECEIVE,
            "wallet",
            &onchain_receive_details("paid-address"),
            Arc::new(crate::onchain::OnchainReceiveDriver)
                as Arc<dyn crate::operation::Driver<crate::OnchainReceiveState>>,
        )
        .await
        .expect("create");

    // A deposit with no final state is a claim in progress.
    assert!(
        federation
            .has_seen_unclaimed_deposit()
            .await
            .expect("lookup")
    );

    // Once a final state lands, the deposit is settled one way or the other and no longer
    // blocks an erase.
    let mut dbtx = db.begin_transaction().await;
    let mut record = dbtx
        .get_value(&OperationRecordKey(id))
        .await
        .expect("the record just created");
    record.final_state = Some("\"claimed\"".to_owned());
    dbtx.insert_entry(&OperationRecordKey(id), &record).await;
    dbtx.commit_tx().await;
    assert!(
        !federation
            .has_seen_unclaimed_deposit()
            .await
            .expect("lookup")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operation_is_found_again_through_a_fresh_handle_over_the_same_store() {
    let root = in_memory_root();
    let db = federation_namespace(&root, [1u8; 32]);
    let id = UpstreamOperationId([5u8; 32]);

    let created = {
        let federation = FederationInner::detached(db.clone(), true);
        let operation = federation
            .create_operation(
                id,
                kinds::ECASH_SEND,
                "mint",
                &serde_json::json!({"notes": "…"}),
                Arc::new(crate::operation::ProbeEcashSendDriver)
                    as Arc<dyn crate::operation::Driver<crate::EcashSendState>>,
            )
            .await
            .expect("create");
        operation.inner().record.clone()
        // Every handle from that run is dropped here, as it would be by a shutdown.
    };

    // A new run over the same store, through a fresh federation handle.
    let reopened = FederationInner::detached(db, true);
    let found = reopened
        .operation(id)
        .await
        .expect("lookup")
        .expect("the operation is still there");
    assert_eq!(found.kind(), crate::OperationKind::EcashSend);
    assert_eq!(found.id(), crate::OperationId::from_upstream(id));
    // The whole record, unchanged: the id is all it takes to pick an operation back up.
    let typed = found.as_ecash_send().expect("a typed handle");
    assert_eq!(typed.inner().record, created);
    // Its state is the v1 mint's to report.
    #[cfg(feature = "v1-modules")]
    assert_eq!(
        typed.state().await.expect("state"),
        crate::EcashSendState::Redeemed
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operation_survives_a_real_close_and_reopen_of_the_store() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let id = UpstreamOperationId([5u8; 32]);

    let created = {
        let root = crate::db::open_native_root(dir.path()).await.expect("open");
        let federation = FederationInner::detached(federation_namespace(&root, [1u8; 32]), true);
        let operation = federation
            .create_operation(
                id,
                kinds::ONCHAIN_RECEIVE,
                "wallet",
                &serde_json::json!({"address": "…"}),
                Arc::new(crate::operation::ProbeEcashSendDriver)
                    as Arc<dyn crate::operation::Driver<crate::EcashSendState>>,
            )
            .await
            .expect("create");
        operation.inner().record.clone()
        // The database handle is dropped here, which is what releases the store.
    };

    let root = crate::db::open_native_root(dir.path())
        .await
        .expect("reopen");
    let federation = FederationInner::detached(federation_namespace(&root, [1u8; 32]), true);
    let found = federation
        .operation(id)
        .await
        .expect("lookup")
        .expect("the operation is still there after a real restart");
    assert_eq!(found.kind(), crate::OperationKind::OnchainReceive);
    assert_eq!(found.raw_kind().module.as_deref(), Some("wallet"));
    // On-chain has a driver, so the typed handle exists here; what this test actually checks
    // is that the record survives a real restart, below.
    assert!(found.as_onchain_receive().is_some());
    // The record itself is byte-for-byte what was written before the restart.
    let db = federation.db();
    let mut dbtx = db.begin_transaction_nc().await;
    assert_eq!(
        dbtx.get_value(&OperationRecordKey(id)).await.as_ref(),
        Some(&created)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn recording_an_attempt_writes_a_running_record_once() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let attempt = UpstreamOperationId([6u8; 32]);

    federation
        .record_recovery_attempt(attempt)
        .await
        .expect("record");

    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx
        .get_value(&OperationRecordKey(attempt))
        .await
        .expect("the attempt's record was written");
    assert_eq!(record.kind, kinds::RECOVERY);
    assert_eq!(record.module, "");
    assert_eq!(record.details, "{}");
    assert_eq!(record.schema_version, READABLE_STATE_SCHEMA);
    assert_eq!(record.final_state, None);
    let indexed: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&crate::db::OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    assert_eq!(indexed, vec![(record.created_at, attempt)]);
    drop(dbtx);

    // A driver observed the rescan finish and recorded it, which a second call must not
    // undo: `record_recovery_attempt` only ever gets the attempt started, never rewrites it.
    let mut dbtx = db.begin_transaction().await;
    let finished = OperationRecord {
        final_state: Some("\"Done\"".to_owned()),
        ..record.clone()
    };
    dbtx.insert_entry(&OperationRecordKey(attempt), &finished)
        .await;
    dbtx.commit_tx().await;

    federation
        .record_recovery_attempt(attempt)
        .await
        .expect("record again");

    let mut dbtx = db.begin_transaction_nc().await;
    assert_eq!(
        dbtx.get_value(&OperationRecordKey(attempt)).await,
        Some(finished)
    );
    let indexed_after: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&crate::db::OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    assert_eq!(indexed_after, vec![(record.created_at, attempt)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn bumping_recovery_wakes_a_subscriber() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let mut updates = federation.recovery_changed();

    federation.bump_recovery();

    updates.changed().await.expect("the sender is still alive");
    assert_eq!(*updates.borrow(), 1);
}

/// A wait that never ends by itself, over a stand-in for the client handle.
///
/// `Arc<()>` stands in because a `ClientHandleArc` cannot be built without a federation to
/// open a client against, and it is the right stand-in: `shutdown_client` reclaims the real
/// one with `Arc::try_unwrap`, so a strong count back at one is exactly the condition these
/// tests are about.
async fn a_wait_that_never_ends(held: std::sync::Arc<()>) -> Result<&'static str> {
    let _held = held;
    futures::future::pending::<()>().await;
    Ok("unreachable")
}

/// A `stop` future in the shape of the client's task-group shutdown token.
async fn told_to_stop(mut rx: tokio::sync::watch::Receiver<bool>) {
    let _ = rx.wait_for(|stopping| *stopping).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_wait_hands_its_answer_back() {
    let handle = std::sync::Arc::new(());
    let (_stop, rx) = tokio::sync::watch::channel(false);

    let answer = wait_holding_client(handle.clone(), told_to_stop(rx), |held| async move {
        drop(held);
        Ok("settled")
    })
    .await
    .expect("the wait finished on its own");

    assert_eq!(answer, "settled");
    assert_eq!(
        std::sync::Arc::strong_count(&handle),
        1,
        "a finished wait keeps nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_wait_gives_the_handle_back_when_the_client_is_told_to_stop() {
    let handle = std::sync::Arc::new(());
    let (stop, rx) = tokio::sync::watch::channel(false);

    // The wait itself never ends, so the only thing that can end it is the stop signal —
    // which is what `quiesce` fires on the client's task group before `shutdown_client`
    // asks for the last reference.
    let (outcome, ()) = tokio::join!(
        wait_holding_client(handle.clone(), told_to_stop(rx), a_wait_that_never_ends),
        async {
            tokio::task::yield_now().await;
            stop.send_replace(true);
        }
    );

    assert_eq!(
        outcome.expect_err("the wait ends with the client").code,
        ErrorCode::FederationClosed
    );
    // Already back by the time the caller is told, with no waiting around for it: the
    // handle is dropped before the answer is sent.
    assert_eq!(
        std::sync::Arc::strong_count(&handle),
        1,
        "the handle a stopped client's wait held was not given back"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_wait_nobody_is_listening_to_gives_the_handle_back() {
    let handle = std::sync::Arc::new(());
    // Never fired: this is the other way a wait ends, with the subscription that wanted the
    // answer dropped before there was one.
    let (_stop, rx) = tokio::sync::watch::channel(false);

    {
        let mut waiting = core::pin::pin!(wait_holding_client(
            handle.clone(),
            told_to_stop(rx),
            a_wait_that_never_ends,
        ));
        let mut cx = core::task::Context::from_waker(futures::task::noop_waker_ref());
        assert!(matches!(
            waiting.as_mut().poll(&mut cx),
            core::task::Poll::Pending
        ));
        assert_eq!(
            std::sync::Arc::strong_count(&handle),
            2,
            "the wait should be holding the handle by now"
        );
    }

    assert!(
        handle_released(&handle).await,
        "the handle was not given back when the caller went away"
    );
}

/// Waits for nothing but this test to hold `handle`.
///
/// The release happens on a task of its own, so this sleeps rather than yielding: yielding
/// hands the runtime back to this same future, which on a multi-threaded runtime can loop
/// through every attempt before another thread has picked the task up at all.
async fn handle_released(handle: &std::sync::Arc<()>) -> bool {
    for _ in 0..1_000 {
        if std::sync::Arc::strong_count(handle) == 1 {
            return true;
        }
        fedimint_core::runtime::sleep(core::time::Duration::from_millis(5)).await;
    }
    false
}

#[tokio::test(flavor = "multi_thread")]
async fn a_swap_is_refused_when_no_client_is_in_place() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    // A detached federation has no client, exactly as one that was closed or erased.
    let federation = FederationInner::detached(db, true);
    let opened = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = opened.clone();

    let err = federation
        .replace_client(|| async move {
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(crate::Error::new(ErrorCode::Internal, "never reached"))
        })
        .await
        .expect_err("no client to replace");

    assert_eq!(err.code, ErrorCode::FederationClosed);
    assert!(
        !opened.load(std::sync::atomic::Ordering::SeqCst),
        "the swap must not open a client on a federation that has none"
    );
}

#[test]
fn a_settle_claim_can_be_taken_only_once_per_client() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);

    let claimed = federation
        .try_start_settle()
        .expect("nothing is claimed yet");
    assert!(federation.is_settling());
    assert_eq!(
        federation.try_start_settle(),
        None,
        "a second settle for the same client must not start"
    );

    federation.finish_settle(claimed);
    assert!(!federation.is_settling());
    assert_eq!(
        federation.try_start_settle(),
        Some(claimed),
        "the claim is free again once the running settle concluded"
    );
}

#[test]
fn finish_settle_ignores_an_identity_it_did_not_claim() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let claimed = federation.try_start_settle().expect("first claim");

    // A stale conclusion, from a settle that has already been superseded, must not clear a
    // later claim it was never watching.
    federation.finish_settle(claimed + 1);

    assert!(
        federation.is_settling(),
        "a claim for a different identity must survive"
    );
}

#[test]
fn recovery_progress_is_read_back_only_for_the_attempt_it_was_published_for() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let attempt = UpstreamOperationId([1u8; 32]);
    let other_attempt = UpstreamOperationId([2u8; 32]);

    assert_eq!(federation.recovery_progress_of(attempt), None);

    let progress = RecoveryProgress {
        complete: 3,
        total: 10,
    };
    federation.publish_recovery_progress(attempt, progress);
    assert_eq!(federation.recovery_progress_of(attempt), Some(progress));
    assert_eq!(
        federation.recovery_progress_of(other_attempt),
        None,
        "a different attempt never reads another attempt's published progress"
    );

    federation.reset_recovery_progress();
    assert_eq!(federation.recovery_progress_of(attempt), None);
}

#[cfg(feature = "extension-api")]
#[test]
fn extensions_are_told_once_about_each_client() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);

    // A recovery's swap and the end of the bring-up it happened in both reach for the
    // extensions with one client.
    assert!(federation.mark_told());
    assert!(!federation.mark_told(), "one client is announced once");

    // The client a later swap puts in place is announced in turn.
    federation.bump_client_identity();
    assert!(federation.mark_told(), "a fresh client is announced");
}

/// Runs extension work that holds `handle` for as long as it runs and never ends on its own.
#[cfg(feature = "extension-api")]
fn run_work_holding(
    handle: &std::sync::Arc<()>,
    client_stop: tokio::sync::watch::Receiver<bool>,
    instance: tokio::sync::watch::Receiver<bool>,
) {
    let held = handle.clone();
    let work = Box::pin(async move {
        let _held = held;
        futures::future::pending::<()>().await;
    });
    run_extension_work(work, told_to_stop(client_stop), instance);
}

#[cfg(feature = "extension-api")]
#[tokio::test(flavor = "multi_thread")]
async fn extension_work_ends_when_the_instance_is_dropped() {
    let handle = std::sync::Arc::new(());
    let (_client_stop, client_stop_rx) = tokio::sync::watch::channel(false);
    let (instance, instance_rx) = tokio::sync::watch::channel(false);
    run_work_holding(&handle, client_stop_rx, instance_rx);

    fedimint_core::runtime::sleep(core::time::Duration::from_millis(50)).await;
    assert_eq!(
        std::sync::Arc::strong_count(&handle),
        2,
        "the work runs until something stops it"
    );

    // What dropping the last handle on an instance does to its shutdown watch.
    drop(instance);
    assert!(
        handle_released(&handle).await,
        "the work kept the client after the instance was dropped"
    );
}

#[cfg(feature = "extension-api")]
#[tokio::test(flavor = "multi_thread")]
async fn extension_work_ends_when_the_instance_shuts_down() {
    let handle = std::sync::Arc::new(());
    let (_client_stop, client_stop_rx) = tokio::sync::watch::channel(false);
    let (instance, instance_rx) = tokio::sync::watch::channel(false);
    run_work_holding(&handle, client_stop_rx, instance_rx);

    instance.send_replace(true);
    assert!(
        handle_released(&handle).await,
        "the work kept the client after the instance shut down"
    );
}

#[cfg(feature = "extension-api")]
#[tokio::test(flavor = "multi_thread")]
async fn extension_work_ends_when_its_client_is_told_to_stop() {
    let handle = std::sync::Arc::new(());
    let (client_stop, client_stop_rx) = tokio::sync::watch::channel(false);
    let (_instance, instance_rx) = tokio::sync::watch::channel(false);
    run_work_holding(&handle, client_stop_rx, instance_rx);

    client_stop.send_replace(true);
    assert!(
        handle_released(&handle).await,
        "the work kept the client after it was told to stop"
    );
}

#[cfg(feature = "extension-api")]
#[tokio::test(flavor = "multi_thread")]
async fn a_recovering_federation_is_awaited_until_it_runs_or_stops() {
    use futures::FutureExt as _;

    let sdk = crate::Sdk::builder()
        .storage(crate::Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let inner = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&in_memory_root(), [1u8; 32]),
        true,
    );
    let federation = Federation::new(inner.clone());
    federation
        .await_running()
        .await
        .expect("a running federation is running already");

    inner.set_status(FederationStatus::Recovering);
    let mut running = Box::pin(federation.await_running());
    assert!(
        running.as_mut().now_or_never().is_none(),
        "still recovering"
    );
    inner.set_status(FederationStatus::Running);
    running.await.expect("the recovery is done");

    inner.set_status(FederationStatus::Recovering);
    let mut running = Box::pin(federation.await_running());
    assert!(
        running.as_mut().now_or_never().is_none(),
        "still recovering"
    );
    inner.set_status(FederationStatus::Closed);
    let err = running.await.expect_err("closed before it ran");
    assert_eq!(err.code, ErrorCode::FederationClosed);

    inner.set_status(FederationStatus::Recovering);
    let mut running = Box::pin(federation.await_running());
    assert!(
        running.as_mut().now_or_never().is_none(),
        "still recovering"
    );
    drop(sdk);
    let err = tokio::time::timeout(core::time::Duration::from_secs(5), running)
        .await
        .expect("the wait ends with the instance")
        .expect_err("the instance went away");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[cfg(feature = "extension-api")]
#[tokio::test(flavor = "multi_thread")]
async fn a_federation_without_a_client_hands_none_out() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = Federation::new(FederationInner::detached(db, true));

    let err = federation
        .client()
        .await
        .expect_err("there is no client to hand out");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

/// Backs multisig with a backend that is never reached.
#[cfg(all(feature = "extension-api", feature = "multisig"))]
struct MultisigExtension;

#[cfg(all(feature = "extension-api", feature = "multisig"))]
impl crate::Extension for MultisigExtension {
    fn multisig(&self) -> Option<Arc<dyn crate::MultisigBackend>> {
        Some(Arc::new(crate::multisig::UnreachableBackend))
    }
}

#[cfg(all(feature = "extension-api", feature = "multisig"))]
#[tokio::test(flavor = "multi_thread")]
async fn multisig_is_offered_where_the_backends_module_runs() {
    let sdk = crate::Sdk::builder()
        .storage(crate::Storage::in_memory())
        .extension(Arc::new(MultisigExtension))
        .build()
        .await
        .expect("an instance opens");
    let inner = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&in_memory_root(), [1u8; 32]),
        true,
    );
    let federation = Federation::new(inner.clone());

    // Until it comes up, no configuration has been read.
    assert!(federation.multisig().is_none());
    assert!(!federation.capabilities().multisig);

    inner.set_module_kinds(&["mint".to_owned()]);
    assert!(federation.multisig().is_none(), "the module is not run");
    assert!(!federation.capabilities().multisig);

    inner.set_module_kinds(&[
        "mint".to_owned(),
        crate::multisig::UnreachableBackend::MODULE.to_owned(),
    ]);
    assert!(federation.multisig().is_some());
    assert!(federation.capabilities().multisig);
    // The other capabilities still come from the record.
    assert!(federation.capabilities().ecash);

    // A handle that outlives its instance still answers the same.
    drop(sdk);
    assert!(federation.multisig().is_some());
    assert!(federation.capabilities().multisig);
}

#[cfg(all(feature = "extension-api", feature = "multisig"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_federation_not_running_offers_multisig_from_its_stored_configuration() {
    use std::collections::BTreeMap;

    use fedimint_core::config::{ClientConfig, ClientModuleConfig, GlobalClientConfig};
    use fedimint_core::core::ModuleKind;
    use fedimint_core::encoding::DynRawFallback;
    use fedimint_core::module::{CoreConsensusVersion, ModuleConsensusVersion};

    let sdk = crate::Sdk::builder()
        .storage(crate::Storage::in_memory())
        .extension(Arc::new(MultisigExtension))
        .build()
        .await
        .expect("an instance opens");
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    // What a client keeps in the store: a configuration declaring the backend's module.
    let config = ClientConfig {
        global: GlobalClientConfig {
            api_endpoints: BTreeMap::new(),
            broadcast_public_keys: None,
            consensus_version: CoreConsensusVersion::new(0, 0),
            meta: BTreeMap::new(),
        },
        modules: BTreeMap::from([(
            0,
            ClientModuleConfig {
                kind: ModuleKind::clone_from_str(crate::multisig::UnreachableBackend::MODULE),
                version: ModuleConsensusVersion::new(0, 0),
                config: DynRawFallback::Raw {
                    module_instance_id: 0,
                    raw: Vec::new(),
                },
            },
        )]),
    };
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&fedimint_client::db::ClientConfigKey, &config)
        .await;
    dbtx.commit_tx().await;
    let inner = FederationInner::detached_in(Arc::downgrade(sdk.inner()), db, false);
    let federation = Federation::new(inner.clone());
    assert!(federation.multisig().is_none());

    reconcile_on_open(&inner).await;
    assert!(federation.multisig().is_some());
    assert!(federation.capabilities().multisig);
}

#[cfg(all(feature = "extension-api", feature = "multisig"))]
#[tokio::test(flavor = "multi_thread")]
async fn multisig_is_not_offered_without_a_backend() {
    let sdk = crate::Sdk::builder()
        .storage(crate::Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let inner = FederationInner::detached_in(
        Arc::downgrade(sdk.inner()),
        federation_namespace(&in_memory_root(), [1u8; 32]),
        true,
    );
    inner.set_module_kinds(&[crate::multisig::UnreachableBackend::MODULE.to_owned()]);
    let federation = Federation::new(inner);
    assert!(federation.multisig().is_none());
    assert!(!federation.capabilities().multisig);
}

#[test]
fn sum_msats_overflow_returns_internal() {
    let mut total = u64::MAX - 1;
    let err =
        super::sum_msats(&mut total, [2]).expect_err("overflowing u64 msats must return Internal");
    assert_eq!(err.code, crate::ErrorCode::Internal);
}
