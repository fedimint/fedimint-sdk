use fedimint_core::db::IDatabaseTransactionOpsCore;

use crate::{ErrorDetails, Storage};

use super::super::*;

/// A valid twelve-word phrase, and a different valid one.
const ONE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                           abandon abandon abandon about";
const TWO: &str = "zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo zoo wrong";

fn mnemonic(phrase: &str) -> Mnemonic {
    phrase.parse().expect("a valid phrase")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_builder_without_storage_refuses_to_guess() {
    let err = Sdk::builder()
        .build()
        .await
        .expect_err("there is no default location");
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_store_keeps_the_seed_it_was_given() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .mnemonic(mnemonic(ONE))
        .build()
        .await
        .expect("a fresh store accepts a supplied seed");
    assert_eq!(sdk.export_mnemonic().words(), mnemonic(ONE).words());
    assert!(sdk.stored_federations().is_empty());
    drop(sdk);

    let reopened = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the stored seed is used when none is supplied");
    assert_eq!(reopened.export_mnemonic().words(), mnemonic(ONE).words());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_instance_keeps_its_location_until_it_is_shut_down() {
    // Until `shutdown`, an instance that is still held holds its location, and a second
    // build has to be told so rather than left waiting inside the store's own file lock,
    // which has no timeout and no error. `shutdown` closes the store and gives the
    // location back even though the handle is still alive, which is what a foreign
    // binding needs: it cannot make its garbage collector drop the handle on demand.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");

    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Sdk::builder()
            .storage(Storage::at(&path).expect("a valid path"))
            .build(),
    )
    .await
    .expect("the second build answers rather than waiting on the first")
    .expect_err("a location whose instance is still running cannot be opened again");
    assert_eq!(err.code, crate::ErrorCode::StorageInUse);

    sdk.shutdown().await.expect("shutdown succeeds");

    let reopened = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Sdk::builder()
            .storage(Storage::at(&path).expect("a valid path"))
            .build(),
    )
    .await
    .expect("the build answers")
    .expect("the location is free once the instance on it is shut down");

    let id = crate::FederationId::from_upstream(fedimint_core::config::FederationId::dummy());
    let err = sdk
        .reopen_federation(&id)
        .await
        .expect_err("the shut-down handle still refuses");
    assert_eq!(err.code, crate::ErrorCode::FederationClosed);
    drop((sdk, reopened));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_federation_handle_does_not_outlive_shutdown() {
    // A federation gets its own slice of the store, so before #513 a handle on one held
    // the whole location after the `Sdk` it came from was shut down and dropped. Now the
    // shutdown closes the store under it, and the handle fails closed instead.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let planted = fedimint_core::config::FederationId::dummy();
    plant_closed_federation(&sdk, planted).await;
    let federation = crate::Federation::new(
        sdk.inner()
            .federation_inner(&planted)
            .expect("the planted federation is there"),
    );

    sdk.shutdown().await.expect("shutdown succeeds");
    drop(sdk);

    let reopened = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Sdk::builder()
            .storage(Storage::at(&path).expect("a valid path"))
            .build(),
    )
    .await
    .expect("the build answers rather than waiting on the handle")
    .expect("a federation handle no longer holds the location");
    assert_eq!(
        reopened.stored_federations().len(),
        1,
        "the reopened instance sees what the first one stored"
    );

    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        federation.activity(None, 10),
    )
    .await
    .expect("the stale handle answers rather than waiting on a closed store")
    .expect_err("the stale handle refuses");
    assert_eq!(err.code, crate::ErrorCode::FederationClosed);
    drop((federation, reopened));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_location_comes_free_once_every_handle_is_dropped_without_shutdown() {
    // The path that does not go through `shutdown`: the store closes, and the claim is
    // given back, when the last handle over it is dropped, and not before. A federation
    // gets its own slice of the store, so a handle on one is enough to hold it.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let planted = fedimint_core::config::FederationId::dummy();
    plant_closed_federation(&sdk, planted).await;
    let federation = crate::Federation::new(
        sdk.inner()
            .federation_inner(&planted)
            .expect("the planted federation is there"),
    );
    drop(sdk);

    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Sdk::builder()
            .storage(Storage::at(&path).expect("a valid path"))
            .build(),
    )
    .await
    .expect("the build answers rather than waiting on the handle")
    .expect_err("a federation handle is enough to hold the location");
    assert_eq!(err.code, crate::ErrorCode::StorageInUse);

    drop(federation);

    Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the location comes free once the last handle goes");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shutdown_retried_after_its_deadline_waits_for_the_same_close() {
    // A first call that gives up waiting for the storage to close has not finished
    // shutting down, and a retry must not report that it has: it waits for the close
    // the first call started, and returns `Ok` only once the location is free.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let running = sdk.inner().db.begin_transaction_nc().await;

    let err = sdk
        .shutdown()
        .await
        .expect_err("the store cannot close under a running transaction");
    assert_eq!(err.code, crate::ErrorCode::Storage);
    let err = sdk
        .shutdown()
        .await
        .expect_err("a retry waits for the same close rather than reporting it done");
    assert_eq!(err.code, crate::ErrorCode::Storage);

    drop(running);
    sdk.shutdown()
        .await
        .expect("the close finishes once the transaction ends");
    Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the location is free once shutdown has returned Ok");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_waiting_on_a_closed_store_ends_when_the_instance_shuts_down() {
    // A call that passed its closed check just before a shutdown asks the closed store
    // for a transaction, which never starts. Raced against the shutdown, it ends with
    // `FederationClosed` instead of leaving its caller waiting for good.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    let db = sdk.inner().db.clone();
    sdk.shutdown().await.expect("shutdown succeeds");

    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        super::super::until_shut_down(Some(sdk.inner().shutdown_watch()), async {
            let _transaction = db.begin_transaction_nc().await;
            Ok(())
        }),
    )
    .await
    .expect("the call answers rather than waiting on the closed store")
    .expect_err("the call is refused");
    assert_eq!(err.code, crate::ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_answers_at_once_keeps_its_answer_after_shutdown() {
    // Both branches are ready on the first poll here. The call's own answer wins every
    // time, so a binding sees the same outcome on every run.
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    sdk.shutdown().await.expect("shutdown succeeds");

    for _ in 0..64 {
        let answer =
            super::super::until_shut_down(Some(sdk.inner().shutdown_watch()), async { Ok(7) })
                .await
                .expect("the call keeps its own answer");
        assert_eq!(answer, 7);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_store_generates_a_seed_when_none_is_supplied() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("a fresh store generates a seed");
    let generated = sdk.export_mnemonic().words();
    assert_eq!(generated.len(), 12);
    drop(sdk);

    let reopened = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the generated seed was written durably");
    assert_eq!(reopened.export_mnemonic().words(), generated);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_different_seed_is_refused_rather_than_papered_over() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .mnemonic(mnemonic(ONE))
        .build()
        .await
        .expect("the first seed is established");
    drop(sdk);

    let err = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .mnemonic(mnemonic(TWO))
        .build()
        .await
        .expect_err("a second seed over the first is refused");
    assert_eq!(err.code, crate::ErrorCode::SeedMismatch);
    match err.detail() {
        Some(ErrorDetails::SeedMismatch { location }) => assert_eq!(location, &path),
        other => panic!("expected the location and nothing else, got {other:?}"),
    }

    let reopened = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the refusal changed nothing");
    assert_eq!(reopened.export_mnemonic().words(), mnemonic(ONE).words());
}

#[tokio::test(flavor = "multi_thread")]
async fn state_without_a_usable_seed_is_orphaned_and_nothing_is_written() {
    // "No seed" must never be read as "fresh storage": writing one over
    // existing state would bind it to a derivation root it did not come
    // from, and the funds would be gone with no local trace of which seed
    // they belonged to.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    {
        let (db, _closer) = Storage::at(&path)
            .expect("a valid path")
            .open()
            .await
            .expect("the store opens");
        let mut dbtx = db.begin_transaction().await;
        dbtx.raw_insert_bytes(&[0x01, 0x02, 0x03], b"someone else's state")
            .await
            .expect("the write succeeds");
        crate::db::commit(dbtx).await.expect("the commit succeeds");
        drop(db);
    }

    let err = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect_err("orphaned storage is refused");
    assert_eq!(err.code, crate::ErrorCode::StorageOrphaned);
    match err.detail() {
        Some(ErrorDetails::StorageOrphaned {
            location,
            seed_present,
        }) => {
            assert_eq!(location, &path);
            assert!(!seed_present);
        }
        other => panic!("expected the orphan detail, got {other:?}"),
    }

    let (db, _closer) = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the store opens");
    let sdk_db = db.with_prefix(crate::db::sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction_nc().await;
    assert!(
        crate::db::read(&mut dbtx, &crate::db::SeedKey)
            .await
            .expect("the read succeeds")
            .is_none(),
        "the refusal must leave the store byte-identical"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unusable_seed_entry_is_reported_as_present_and_left_alone() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let planted: &[u8] = b"\xff\xff\xff";
    {
        let (db, _closer) = Storage::at(&path)
            .expect("a valid path")
            .open()
            .await
            .expect("the store opens");
        let mut dbtx = db.begin_transaction().await;
        // The seed lives at the SDK tag, then the seed record's own prefix.
        dbtx.raw_insert_bytes(&[crate::db::SDK_NAMESPACE_TAG, 0x01], planted)
            .await
            .expect("the write succeeds");
        crate::db::commit(dbtx).await.expect("the commit succeeds");
        drop(db);
    }

    let err = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect_err("an unreadable seed is refused");
    assert_eq!(err.code, crate::ErrorCode::StorageOrphaned);
    match err.detail() {
        Some(ErrorDetails::StorageOrphaned { seed_present, .. }) => assert!(seed_present),
        other => panic!("expected the orphan detail, got {other:?}"),
    }

    let (db, _closer) = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the store opens");
    let mut dbtx = db.begin_transaction_nc().await;
    let found = dbtx
        .raw_get_bytes(&[crate::db::SDK_NAMESPACE_TAG, 0x01])
        .await
        .expect("the read succeeds");
    assert_eq!(
        found.as_deref(),
        Some(planted),
        "the entry is left as it was found"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_in_memory_store_never_mismatches() {
    // Each value names a store of its own and always starts empty, so a
    // supplied seed is always the first one.
    for phrase in [ONE, TWO] {
        let sdk = Sdk::builder()
            .storage(Storage::in_memory())
            .mnemonic(mnemonic(phrase))
            .build()
            .await
            .expect("an in-memory store accepts any seed");
        assert_eq!(sdk.export_mnemonic().words(), mnemonic(phrase).words());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_instance_on_one_location_is_refused() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let first = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the first instance opens");
    let err = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect_err("the second instance is refused");
    assert_eq!(err.code, crate::ErrorCode::StorageInUse);
    drop(first);
}

// No test here exercises `close_federation`'s write-failure -> quarantine path (the
// federation is already stopped, but the durable write of `Closed` fails);
// `crate::db::failing` provides a `Database` whose commits fail on demand for one. The fix
// is reviewed by inspection instead: setting the in-memory status right after the
// federation is retired, before its durable write is even attempted, is the same ordering
// `forget_federation` below already uses (its own phase 1 sets `Closed` right after
// `quiesce`); the quarantine-on-failure half is new here and has no analogue to lean on.

// No test here exercises `reopen_federation`/`restore` preserving `start`'s revalidated
// record instead of clobbering it with the pre-revalidation snapshot: `start` only
// refreshes the record when the live client's configuration disagrees with what was last
// written, which needs a client actually opened against a federation, and neither
// `plant_closed_federation` below nor any other planted-record helper in this module opens
// one. Exercising the refresh itself needs a real federation whose configuration changed
// between two opens, which is beyond what `tests/integration.rs`'s devimint harness drives
// today. Reviewed by inspection instead: `reopen_federation` and `restore` both now build
// on `start`'s returned record rather than on the snapshot taken before calling it.

/// Adds the SDK's own mint module a second time.
#[cfg(feature = "extension-api")]
struct SecondMint;

#[cfg(feature = "extension-api")]
impl crate::Extension for SecondMint {
    fn module_inits(&self) -> Vec<fedimint_client::module_init::DynClientModuleInit> {
        vec![fedimint_mintv2_client::MintClientInit.into()]
    }
}

#[cfg(feature = "extension-api")]
#[tokio::test(flavor = "multi_thread")]
async fn an_extension_adding_a_registered_kind_is_refused_before_storage_is_touched() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let location = dir.path().join("wallet");
    let path = location.to_str().expect("a utf-8 path").to_owned();

    let err = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .extension(Arc::new(SecondMint))
        .build()
        .await
        .expect_err("a second mint module is refused");
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);
    assert!(
        !location.exists(),
        "the storage location is not even created"
    );
}

/// Provides a multisig backend.
#[cfg(all(feature = "extension-api", feature = "multisig"))]
struct MultisigBacking;

#[cfg(all(feature = "extension-api", feature = "multisig"))]
impl crate::Extension for MultisigBacking {
    fn multisig(&self) -> Option<Arc<dyn crate::MultisigBackend>> {
        Some(Arc::new(crate::multisig::UnreachableBackend))
    }
}

#[cfg(all(feature = "extension-api", feature = "multisig"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_second_multisig_backend_is_refused() {
    let err = Sdk::builder()
        .storage(Storage::in_memory())
        .extension(Arc::new(MultisigBacking))
        .extension(Arc::new(MultisigBacking))
        .build()
        .await
        .expect_err("one backend at most");
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);

    Sdk::builder()
        .storage(Storage::in_memory())
        .extension(Arc::new(MultisigBacking))
        .build()
        .await
        .expect("one is fine");
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_an_unknown_federation_is_not_an_error() {
    // "An id that names no open federation" includes one this storage has
    // never heard of: an application retrying a close should not have to
    // tell those two apart.
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = crate::FederationId::from_upstream(fedimint_core::config::FederationId::dummy());
    sdk.close_federation(&id)
        .await
        .expect("closing is idempotent");
    assert_eq!(sdk.federation_status(&id), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn reopening_an_unknown_federation_is_refused() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = crate::FederationId::from_upstream(fedimint_core::config::FederationId::dummy());
    let err = sdk
        .reopen_federation(&id)
        .await
        .expect_err("there is nothing to reopen");
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_an_unknown_federation_is_not_an_error() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = crate::FederationId::from_upstream(fedimint_core::config::FederationId::dummy());
    sdk.forget_federation(&id)
        .await
        .expect("erasing nothing succeeds");
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_is_idempotent_and_closes_every_fallible_call() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .mnemonic(mnemonic(ONE))
        .build()
        .await
        .expect("an instance opens");
    sdk.shutdown().await.expect("the first shutdown succeeds");
    sdk.shutdown().await.expect("and so does the second");

    let id = crate::FederationId::from_upstream(fedimint_core::config::FederationId::dummy());
    let err = sdk
        .reopen_federation(&id)
        .await
        .expect_err("a shut-down instance refuses");
    assert_eq!(err.code, crate::ErrorCode::FederationClosed);

    // The three exceptions keep working, which is what makes shutdown safe
    // to call from a teardown path.
    assert_eq!(sdk.export_mnemonic().words(), mnemonic(ONE).words());
    assert!(sdk.stored_federations().is_empty());
    assert_eq!(sdk.federation_status(&id), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_taken_after_shutdown_reports_it_first() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    sdk.shutdown().await.expect("shutdown succeeds");

    let mut updates = sdk.federation_status_updates();
    let err = updates
        .next()
        .await
        .expect_err("the very first call reports it");
    assert_eq!(err.code, crate::ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_drains_the_current_state_of_every_federation_first() {
    // A list screen has to be able to read nothing but this stream, so the
    // first calls are the snapshot rather than only what changes next.
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let planted = fedimint_core::config::FederationId::dummy();
    plant_closed_federation(&sdk, planted).await;

    let mut updates = sdk.federation_status_updates();
    let first = updates.next().await.expect("the snapshot is delivered");
    assert_eq!(first.id, crate::FederationId::from_upstream(planted));
    assert_eq!(first.status, FederationStatus::Closed);
}

/// Puts a closed federation into an instance without a live federation to
/// join, so the lifecycle calls that need no client can be tested natively.
async fn plant_closed_federation(sdk: &Sdk, id: fedimint_core::config::FederationId) {
    plant_federation(
        sdk,
        id,
        Some(2),
        crate::db::StoredStatus::Closed,
        FederationStatus::Closed,
    )
    .await;
}

/// Puts a federation of the module generation `generation` into an instance, stored as `stored`
/// and live as `live`, without a live federation to join.
async fn plant_federation(
    sdk: &Sdk,
    id: fedimint_core::config::FederationId,
    generation: Option<u8>,
    stored: crate::db::StoredStatus,
    live: FederationStatus,
) {
    use crate::db::{FederationRecord, StoredCapabilities, StoredNetwork};

    let record = FederationRecord {
        invite: fedimint_core::invite_code::InviteCode::new(
            fedimint_core::util::SafeUrl::parse("wss://guardian.example:5000")
                .expect("a valid url"),
            fedimint_core::PeerId::from(0),
            id,
            None,
        ),
        network: StoredNetwork::Regtest,
        status: stored,
        capabilities: StoredCapabilities {
            ecash: true,
            lightning: false,
            onchain: false,
        },
        generation,
        name: Some("Planted".to_owned()),
    };
    crate::db::write_federation(&sdk.inner().db, &id, &record)
        .await
        .expect("the row is written");
    let config_meta = std::collections::BTreeMap::new();
    sdk.inner()
        .insert(Arc::new(crate::federation::FederationInner::new(
            id,
            Arc::downgrade(sdk.inner()),
            sdk.inner()
                .db
                .with_prefix(crate::db::federation_prefix(&id).to_vec()),
            record,
            config_meta,
            live,
            None,
        )));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_erase_arrives_as_an_ordinary_update_carrying_forgotten() {
    // Being forgotten is not the end of the stream: it is the last update
    // for that id, so a list screen drops the row and keeps listening.
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    plant_closed_federation(&sdk, id).await;

    let mut updates = sdk.federation_status_updates();
    let snapshot = updates.next().await.expect("the snapshot is delivered");
    assert_eq!(snapshot.status, FederationStatus::Closed);

    let public = crate::FederationId::from_upstream(id);
    sdk.forget_federation(&public)
        .await
        .expect("the erase completes");

    // The tombstone and the completion are both changes, in that order.
    let committed = updates.next().await.expect("the tombstone is announced");
    assert_eq!(committed.id, public);
    assert_eq!(committed.status, FederationStatus::Forgetting);
    let gone = updates.next().await.expect("the completion is announced");
    assert_eq!(gone.id, public);
    assert_eq!(gone.status, FederationStatus::Forgotten);
}

#[cfg(not(feature = "v1-modules"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_v1_federation_is_not_forgotten_by_a_build_without_the_v1_modules() {
    // No client of this build can read a v1 federation's balance, so the guards that keep its
    // ecash from being deleted could not see any. Nothing is stopped or written either, whatever
    // the federation was doing: a build with the v1 modules finds it as it was.
    use crate::db::StoredStatus;

    for (stored, live) in [
        (StoredStatus::Joining, FederationStatus::Closed),
        (StoredStatus::Open, FederationStatus::Running),
        (StoredStatus::Closed, FederationStatus::Closed),
    ] {
        let sdk = Sdk::builder()
            .storage(Storage::in_memory())
            .build()
            .await
            .expect("an instance opens");
        let id = fedimint_core::config::FederationId::dummy();
        plant_federation(&sdk, id, Some(1), stored, live.clone()).await;

        let public = crate::FederationId::from_upstream(id);
        let refused = sdk.forget_federation(&public).await;
        assert_eq!(
            refused.map_err(|err| err.code),
            Err(crate::ErrorCode::UnsupportedFederation),
            "{stored:?}"
        );
        assert_eq!(sdk.federation_status(&public), Some(live), "{stored:?}");
        let on_disk = crate::db::read_federation(&sdk.inner().db, &id)
            .await
            .expect("the row reads")
            .expect("the row is there");
        assert_eq!(on_disk.status, stored);
    }
}

#[cfg(not(feature = "v1-modules"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_committed_v1_erase_is_finished_by_a_build_without_the_v1_modules() {
    // The refusal above is for starting an erase. One that is committed already, say because a
    // storage error stopped it half way, is owed and needs no client, so a retry finishes it
    // without a restart.
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    plant_federation(
        &sdk,
        id,
        Some(1),
        crate::db::StoredStatus::Forgetting,
        FederationStatus::Forgetting,
    )
    .await;

    let public = crate::FederationId::from_upstream(id);
    sdk.forget_federation(&public)
        .await
        .expect("the erase completes");
    assert_eq!(sdk.federation_status(&public), None);
    let on_disk = crate::db::read_federation(&sdk.inner().db, &id)
        .await
        .expect("the row reads");
    assert!(on_disk.is_none());
}

#[cfg(not(feature = "v1-modules"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_v1_federation_is_quarantined_with_its_recovery_left_as_it_was() {
    // A recovery is repaired before its federation opens. A build without the v1 modules refuses
    // a v1 federation before that, at a restart and at a reopen, so a build with them finds the
    // attempt and its operation record as they were.
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    use crate::db::{OperationRecordKey, RecoveryRecord, StoredStatus};

    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let id = fedimint_core::config::FederationId::dummy();
    let attempt = fedimint_core::core::OperationId([3u8; 32]);

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    plant_federation(
        &sdk,
        id,
        Some(1),
        StoredStatus::Open,
        FederationStatus::Running,
    )
    .await;
    // An attempt without its operation record, which an open would write.
    crate::db::write_recovery(&sdk.inner().db, &id, &RecoveryRecord { attempt })
        .await
        .expect("the recovery record is written");
    drop(sdk);

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the instance reopens");
    let public = crate::FederationId::from_upstream(id);
    match sdk.federation_status(&public) {
        Some(FederationStatus::Quarantined { diagnostic }) => {
            assert_eq!(diagnostic.code, crate::ErrorCode::UnsupportedFederation);
        }
        other => panic!("expected the federation quarantined, got {other:?}"),
    }
    let refused = sdk.reopen_federation(&public).await;
    assert_eq!(
        refused.map(|_| ()).map_err(|err| err.code),
        Err(crate::ErrorCode::UnsupportedFederation)
    );

    let recovery = crate::db::read_recovery(&sdk.inner().db, &id)
        .await
        .expect("the recovery record reads")
        .expect("the recovery record is there");
    assert_eq!(recovery.attempt, attempt);
    let federation = sdk.inner().federation_inner(&id).expect("it is listed");
    let db = federation.db();
    let mut dbtx = db.begin_transaction_nc().await;
    let written = dbtx.get_value(&OperationRecordKey(attempt)).await;
    assert!(written.is_none());
    let on_disk = crate::db::read_federation(&sdk.inner().db, &id)
        .await
        .expect("the row reads")
        .expect("the row is there");
    assert_eq!(on_disk.status, StoredStatus::Open);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_committed_erase_survives_a_restart_and_is_finished_by_the_next_build() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let id = fedimint_core::config::FederationId::dummy();

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    plant_closed_federation(&sdk, id).await;
    let public = crate::FederationId::from_upstream(id);
    sdk.forget_federation(&public)
        .await
        .expect("the erase completes");
    assert_eq!(sdk.federation_status(&public), None);
    drop(sdk);

    let reopened = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the instance reopens");
    assert_eq!(reopened.federation_status(&public), None);
    assert!(reopened.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_erase_removes_the_recovery_record() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    plant_closed_federation(&sdk, id).await;
    crate::db::write_recovery(
        &sdk.inner().db,
        &id,
        &crate::db::RecoveryRecord {
            attempt: fedimint_core::core::OperationId([1u8; 32]),
        },
    )
    .await
    .expect("the recovery record is written");

    sdk.inner()
        .finish_erase(&id)
        .await
        .expect("the erase finishes");

    assert_eq!(
        crate::db::read_recovery(&sdk.inner().db, &id)
            .await
            .expect("read"),
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_federation_is_listed_and_stays_closed_across_a_restart() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);

    let sdk = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("an instance opens");
    plant_closed_federation(&sdk, id).await;
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert!(sdk.federation(&public).is_none());
    assert_eq!(sdk.stored_federations().len(), 1);
    drop(sdk);

    let reopened = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the instance reopens");
    // Later builds do not undo a deliberate close.
    assert_eq!(
        reopened.federation_status(&public),
        Some(FederationStatus::Closed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_refuses_repeatedly_with_unsettled_ecash_send() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let op_id = fedimint_core::core::OperationId([42u8; 32]);
    let record = crate::db::OperationRecord {
        schema_version: 0,
        kind: crate::operation::kinds::ECASH_SEND.to_string(),
        module: "mintv2".to_string(),
        created_at: 1_000,
        details: "{}".to_string(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let db = fed_inner.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&crate::db::OperationRecordKey(op_id), &record)
        .await;
    dbtx.commit_tx().await;

    // The first forget attempt must refuse because of the unsettled send.
    let err1 = sdk
        .forget_federation(&public)
        .await
        .expect_err("first forget must refuse");
    assert_eq!(err1.code, crate::ErrorCode::PendingOperations);

    // A second forget attempt (where the client is already None/closed) must STILL refuse,
    // never falling through to erase the federation and discard notes.
    let err2 = sdk
        .forget_federation(&public)
        .await
        .expect_err("second forget must also refuse");
    assert_eq!(err2.code, crate::ErrorCode::PendingOperations);

    // The federation remains stored and closed.
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

/// A deposit the wallet found while nothing was reading its announcements has no record
/// yet. The erase guard reads them first, so the claim in progress still blocks the
/// erase.
#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn forget_refuses_a_deposit_the_wallet_found_and_nothing_recorded() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    use crate::onchain::deposit_fixtures::{a_paid_v1_address, txid};

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let deposit = fedimint_core::core::OperationId([44u8; 32]);
    let db = fed_inner.db();
    a_paid_v1_address(&db, deposit, txid(1), 0).await;
    assert!(
        db.begin_transaction_nc()
            .await
            .get_value(&crate::db::OperationRecordKey(deposit))
            .await
            .is_none(),
        "nothing has read the announcement yet"
    );

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("a deposit that is still being claimed must refuse the erase");
    assert_eq!(err.code, crate::ErrorCode::PendingOperations);
    // And again, with the record now written.
    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("a second forget must also refuse");
    assert_eq!(err.code, crate::ErrorCode::PendingOperations);

    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn close_then_forget_refuses_with_unsettled_ecash_send() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let op_id = fedimint_core::core::OperationId([43u8; 32]);
    let record = crate::db::OperationRecord {
        schema_version: 0,
        kind: crate::operation::kinds::ECASH_SEND.to_string(),
        module: "mintv2".to_string(),
        created_at: 1_000,
        details: "{}".to_string(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let db = fed_inner.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&crate::db::OperationRecordKey(op_id), &record)
        .await;
    dbtx.commit_tx().await;

    // Calling close explicitly first.
    sdk.close_federation(&public).await.expect("close succeeds");
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );

    // Forgetting a federation that was already closed must still check SDK records
    // and refuse deletion when an unsettled send exists.
    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("forgetting closed federation with unsettled send must refuse");
    assert_eq!(err.code, crate::ErrorCode::PendingOperations);

    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

async fn plant_client_config(
    sdk: &Sdk,
    id: fedimint_core::config::FederationId,
    modules: BTreeMap<u16, fedimint_core::config::ClientModuleConfig>,
) {
    use fedimint_core::config::{ClientConfig, GlobalClientConfig};
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
    use fedimint_core::module::CoreConsensusVersion;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let config = ClientConfig {
        global: GlobalClientConfig {
            api_endpoints: BTreeMap::new(),
            broadcast_public_keys: None,
            consensus_version: CoreConsensusVersion::new(0, 0),
            meta: BTreeMap::new(),
        },
        modules,
    };
    let db = fed_inner.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&fedimint_client::db::ClientConfigKey, &config)
        .await;
    dbtx.commit_tx().await;
}

#[cfg(feature = "v1-modules")]
fn mint_v1_module_config() -> fedimint_core::config::ClientModuleConfig {
    fedimint_core::config::ClientModuleConfig::from_typed(
        0,
        fedimint_mint_common::KIND,
        fedimint_mint_common::MODULE_CONSENSUS_VERSION,
        fedimint_mint_common::config::MintClientConfig {
            tbs_pks: fedimint_core::Tiered::default(),
            fee_consensus: fedimint_mint_common::config::FeeConsensus::zero(),
            peer_tbs_pks: BTreeMap::new(),
            max_notes_per_denomination: 0,
        },
    )
}

fn mint_v2_module_config(
    module_instance_id: u16,
    unit: AmountUnit,
) -> fedimint_core::config::ClientModuleConfig {
    fedimint_core::config::ClientModuleConfig::from_typed(
        module_instance_id,
        fedimint_mintv2_common::KIND,
        fedimint_mintv2_common::MODULE_CONSENSUS_VERSION,
        fedimint_mintv2_common::config::MintClientConfig {
            tbs_agg_pks: BTreeMap::new(),
            tbs_pks: BTreeMap::new(),
            fee_consensus: fedimint_mintv2_common::config::FeeConsensus::new(0).expect("zero fee"),
            amount_unit: unit,
        },
    )
}

#[cfg(feature = "v1-modules")]
fn test_keypair() -> fedimint_core::secp256k1::Keypair {
    let secp = fedimint_core::secp256k1::Secp256k1::new();
    let sk =
        fedimint_core::secp256k1::SecretKey::from_slice(&[7u8; 32]).expect("a valid secret key");
    fedimint_core::secp256k1::Keypair::from_secret_key(&secp, &sk)
}

#[cfg(feature = "v1-modules")]
async fn plant_v1_note(sdk: &Sdk, id: fedimint_core::config::FederationId, msats: u64) {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let pair = test_keypair();
    let note_key = fedimint_mint_client::client_db::NoteKey {
        amount: fedimint_core::Amount::from_msats(msats),
        nonce: fedimint_mint_common::Nonce(pair.public_key()),
    };
    let note = fedimint_mint_client::SpendableNoteUndecoded {
        signature: [0u8; 48],
        spend_key: pair,
    };
    let (module_db, _) = fed_inner.db().with_prefix_module_id(0);
    let mut dbtx = module_db.begin_transaction().await;
    dbtx.insert_entry(&note_key, &note).await;
    dbtx.commit_tx().await;
}

fn dummy_v2_note_key_bytes(denom: u8) -> Vec<u8> {
    use fedimint_core::db::{DatabaseKey, DatabaseRecord};
    use fedimint_core::encoding::Encodable;
    use fedimint_mintv2_client::client_db::SpendableNoteKey;

    let mut bytes = vec![<SpendableNoteKey as DatabaseRecord>::DB_PREFIX];
    bytes.extend(fedimint_mintv2_common::Denomination(denom).consensus_encode_to_vec());
    bytes.extend([7u8; 32]);
    // Compressed BLS12-381 G1 point at infinity (`0xc0` followed by 47 zero bytes).
    bytes.push(0xc0);
    bytes.extend([0u8; 47]);
    let decoded =
        <SpendableNoteKey as DatabaseKey>::from_bytes(&bytes, &ModuleDecoderRegistry::default())
            .expect("a valid mintv2 spendable note key");
    assert_eq!(decoded.0.denomination.0, denom);
    bytes
}

async fn plant_v2_note(
    sdk: &Sdk,
    id: fedimint_core::config::FederationId,
    module_id: u16,
    denom: u8,
) {
    let note = dummy_v2_note_key_bytes(denom);
    let (module_db, _) = sdk
        .inner()
        .federation_inner(&id)
        .expect("planted")
        .db()
        .with_prefix_module_id(module_id);
    let mut dbtx = module_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&note, &[])
        .await
        .expect("note inserted");
    crate::db::commit(dbtx).await.expect("committed");
}

#[cfg(feature = "v1-modules")]
#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_v1_federation_refuses_repeatedly_with_balance() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_federation(
        &sdk,
        id,
        Some(1),
        crate::db::StoredStatus::Closed,
        FederationStatus::Closed,
    )
    .await;
    plant_client_config(&sdk, id, BTreeMap::from([(0, mint_v1_module_config())])).await;
    plant_v1_note(&sdk, id, 1_000).await;

    for _ in 0..2 {
        let err = sdk
            .forget_federation(&public)
            .await
            .expect_err("forget with v1 balance must refuse");
        assert_eq!(err.code, crate::ErrorCode::BalanceNotEmpty);
        match err.detail() {
            Some(ErrorDetails::BalanceNotEmpty { remaining }) => {
                assert_eq!(*remaining, Amount::from_msats(1_000));
            }
            other => panic!("expected BalanceNotEmpty detail, got {other:?}"),
        }
    }

    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_v2_federation_checks_only_bitcoin_balance() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;

    // A custom-unit mintv2 module alone does not hold Bitcoin ecash, so an erase
    // proceeds even when a note exists under its module prefix.
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::new_custom(99)))]),
    )
    .await;
    let custom_note = dummy_v2_note_key_bytes(10); // 2^10 = 1024 msats
    let (custom_db, _) = sdk
        .inner()
        .federation_inner(&id)
        .expect("planted")
        .db()
        .with_prefix_module_id(0);
    let mut dbtx = custom_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&custom_note, &[])
        .await
        .expect("note inserted");
    crate::db::commit(dbtx).await.expect("committed");

    sdk.forget_federation(&public)
        .await
        .expect("custom-unit-only closed v2 federation erases");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());

    // With both a custom-unit module (0) and a BITCOIN module (1), only BITCOIN counts
    // toward the balance guard, and both attempts must refuse with its exact amount.
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([
            (0, mint_v2_module_config(0, AmountUnit::new_custom(99))),
            (1, mint_v2_module_config(1, AmountUnit::BITCOIN)),
        ]),
    )
    .await;
    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let (custom_db, _) = fed_inner.db().with_prefix_module_id(0);
    let mut dbtx = custom_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&custom_note, &[])
        .await
        .expect("custom note inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let btc_note = dummy_v2_note_key_bytes(9); // 2^9 = 512 msats
    let (btc_db, _) = fed_inner.db().with_prefix_module_id(1);
    let mut dbtx = btc_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&btc_note, &[])
        .await
        .expect("bitcoin note inserted");
    crate::db::commit(dbtx).await.expect("committed");

    for _ in 0..2 {
        let err = sdk
            .forget_federation(&public)
            .await
            .expect_err("closed v2 federation with bitcoin balance must refuse");
        assert_eq!(err.code, crate::ErrorCode::BalanceNotEmpty);
        match err.detail() {
            Some(ErrorDetails::BalanceNotEmpty { remaining }) => {
                assert_eq!(*remaining, Amount::from_msats(512));
            }
            other => panic!("expected BalanceNotEmpty detail, got {other:?}"),
        }
    }

    // Clearing the Bitcoin note allows the erase to succeed even with the custom note left.
    let mut dbtx = btc_db.begin_transaction().await;
    dbtx.raw_remove_entry(&btc_note)
        .await
        .expect("note removed");
    crate::db::commit(dbtx).await.expect("committed");
    sdk.forget_federation(&public)
        .await
        .expect("empty-bitcoin closed v2 federation erases");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_federation_refuses_with_active_client_operation() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let op_id = fedimint_core::core::OperationId([77u8; 32]);
    let state_key = fedimint_client::sm::executor::ActiveStateKeyBytes {
        operation_id: op_id,
        module_instance_id: 0,
        state: vec![0, 0, 1],
    };
    let meta = fedimint_client_module::sm::ActiveStateMeta {
        created_at: std::time::SystemTime::UNIX_EPOCH,
    };
    let db = fed_inner.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&state_key, &meta).await;
    dbtx.commit_tx().await;

    // An active state without an operation log entry (such as an internal background SM)
    // does not correspond to a user operation, matching `Client::get_active_operations`.
    assert!(
        !fed_inner
            .has_active_operations_in_db(&sdk.inner().module_inits)
            .await
            .expect("db read succeeds")
    );

    let op_log_key = fedimint_client::db::OperationLogKey {
        operation_id: op_id,
    };
    let op_log_entry = fedimint_client_module::oplog::OperationLogEntry::new(
        "mintv2".to_owned(),
        fedimint_client_module::oplog::JsonStringed(serde_json::json!({})),
        None,
    );
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&op_log_key, &op_log_entry).await;
    dbtx.commit_tx().await;

    for _ in 0..2 {
        let err = sdk
            .forget_federation(&public)
            .await
            .expect_err("active operation on closed federation must refuse");
        assert_eq!(err.code, crate::ErrorCode::PendingOperations);
    }
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_federation_ignores_active_state_for_unconfigured_module() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
    use fedimint_core::encoding::Encodable;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let op_99 = fedimint_core::core::OperationId([99u8; 32]);
    let mut state_bytes = Encodable::consensus_encode_to_vec(&99u16);
    state_bytes.push(1);
    let state_99 = fedimint_client::sm::executor::ActiveStateKeyBytes {
        operation_id: op_99,
        module_instance_id: 99,
        state: state_bytes,
    };
    let meta = fedimint_client_module::sm::ActiveStateMeta {
        created_at: std::time::SystemTime::UNIX_EPOCH,
    };
    let op_log_entry = fedimint_client_module::oplog::OperationLogEntry::new(
        "custom".to_owned(),
        fedimint_client_module::oplog::JsonStringed(serde_json::json!({})),
        None,
    );

    let db = fed_inner.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&state_99, &meta).await;
    dbtx.insert_entry(
        &fedimint_client::db::OperationLogKey {
            operation_id: op_99,
        },
        &op_log_entry,
    )
    .await;
    dbtx.commit_tx().await;

    // An active state under a module instance ID missing from client config is ignored,
    // matching `Client::get_active_operations` filtering out uninitialized modules.
    assert!(
        !fed_inner
            .has_active_operations_in_db(&sdk.inner().module_inits)
            .await
            .expect("db read succeeds")
    );
    sdk.forget_federation(&public)
        .await
        .expect("unconfigured module state does not block erase");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_federation_refuses_with_transaction_submission_active_state() {
    use fedimint_client_module::transaction::TRANSACTION_SUBMISSION_MODULE_INSTANCE;
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
    use fedimint_core::encoding::Encodable;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let op_tx = fedimint_core::core::OperationId([88u8; 32]);
    let mut state_bytes =
        Encodable::consensus_encode_to_vec(&TRANSACTION_SUBMISSION_MODULE_INSTANCE);
    state_bytes.push(1);
    let state_tx = fedimint_client::sm::executor::ActiveStateKeyBytes {
        operation_id: op_tx,
        module_instance_id: TRANSACTION_SUBMISSION_MODULE_INSTANCE,
        state: state_bytes,
    };
    let meta = fedimint_client_module::sm::ActiveStateMeta {
        created_at: std::time::SystemTime::UNIX_EPOCH,
    };
    let op_log_entry = fedimint_client_module::oplog::OperationLogEntry::new(
        "tx".to_owned(),
        fedimint_client_module::oplog::JsonStringed(serde_json::json!({})),
        None,
    );

    let db = fed_inner.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&state_tx, &meta).await;
    dbtx.insert_entry(
        &fedimint_client::db::OperationLogKey {
            operation_id: op_tx,
        },
        &op_log_entry,
    )
    .await;
    dbtx.commit_tx().await;

    // An active state under `TRANSACTION_SUBMISSION_MODULE_INSTANCE` does block erase.
    assert!(
        fed_inner
            .has_active_operations_in_db(&sdk.inner().module_inits)
            .await
            .expect("db read succeeds")
    );
    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("tx submission active state must refuse erase");
    assert_eq!(err.code, crate::ErrorCode::PendingOperations);
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_incomplete_recovery_still_skips_guards() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;
    plant_v2_note(&sdk, id, 0, 10).await;

    // An incomplete recovery record (no finished `Done` operation record) marks the
    // stored balance as provisional and unspendable even when the federation is closed.
    crate::db::write_recovery(
        &sdk.inner().db,
        &id,
        &crate::db::RecoveryRecord {
            attempt: fedimint_core::core::OperationId([88u8; 32]),
        },
    )
    .await
    .expect("recovery record written");

    sdk.forget_federation(&public)
        .await
        .expect("incomplete recovery skips guards even when closed");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_recovery_keeps_guards() {
    use fedimint_core::db::DatabaseKeyPrefix;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;
    plant_v2_note(&sdk, id, 0, 10).await;

    // Plant an unreadable/corrupted recovery record raw entry in the root database.
    let recovery_key = DatabaseKeyPrefix::to_bytes(&crate::db::RecoveryKey(id));
    let sdk_db = sdk.inner().db.with_prefix(crate::db::sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&recovery_key, &[0xff, 0xff])
        .await
        .expect("corrupt recovery inserted");
    crate::db::commit(dbtx).await.expect("committed");

    // Unreadable recovery bytes must not skip phase-2 guards and erase spendable notes.
    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted recovery must keep balance guard");
    assert_eq!(err.code, crate::ErrorCode::BalanceNotEmpty);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_recovery_keeps_unsettled_send_guard() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let op_id = fedimint_core::core::OperationId([91u8; 32]);
    let record = crate::db::OperationRecord {
        schema_version: 0,
        kind: crate::operation::kinds::ECASH_SEND.to_string(),
        module: "mintv2".to_string(),
        created_at: 1_000,
        details: "{}".to_string(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.insert_entry(&crate::db::OperationRecordKey(op_id), &record)
        .await;
    dbtx.commit_tx().await;

    let recovery_key = DatabaseKeyPrefix::to_bytes(&crate::db::RecoveryKey(id));
    let sdk_db = sdk.inner().db.with_prefix(crate::db::sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&recovery_key, &[0xff, 0xff])
        .await
        .expect("corrupt recovery inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted recovery must keep unsettled ecash send guard");
    assert_eq!(err.code, crate::ErrorCode::PendingOperations);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_operation_record_keeps_guards() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    let attempt = fedimint_core::core::OperationId([89u8; 32]);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;
    plant_v2_note(&sdk, id, 0, 10).await;

    crate::db::write_recovery(&sdk.inner().db, &id, &crate::db::RecoveryRecord { attempt })
        .await
        .expect("recovery record written");

    let op_key = DatabaseKeyPrefix::to_bytes(&crate::db::OperationRecordKey(attempt));
    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&op_key, &[0xff, 0xff])
        .await
        .expect("corrupt operation record inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted operation record must keep balance guard");
    assert_eq!(err.code, crate::ErrorCode::BalanceNotEmpty);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_operation_record_empty_wallet_returns_internal() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    let attempt = fedimint_core::core::OperationId([93u8; 32]);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;

    crate::db::write_recovery(&sdk.inner().db, &id, &crate::db::RecoveryRecord { attempt })
        .await
        .expect("recovery record written");

    let op_key = DatabaseKeyPrefix::to_bytes(&crate::db::OperationRecordKey(attempt));
    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&op_key, &[0xff, 0xff])
        .await
        .expect("corrupt operation record inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted operation record on empty wallet must return Internal");
    assert_eq!(err.code, crate::ErrorCode::Internal);
    let deposit_err = fed_inner
        .has_seen_unclaimed_deposit()
        .await
        .expect_err("unclaimed deposit scan must also return Internal");
    assert_eq!(deposit_err.code, crate::ErrorCode::Internal);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_recovery_final_state_keeps_guards() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    let attempt = fedimint_core::core::OperationId([92u8; 32]);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;
    plant_v2_note(&sdk, id, 0, 10).await;

    crate::db::write_recovery(&sdk.inner().db, &id, &crate::db::RecoveryRecord { attempt })
        .await
        .expect("recovery record written");

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.insert_entry(
        &crate::db::OperationRecordKey(attempt),
        &crate::db::OperationRecord {
            schema_version: crate::operation::READABLE_STATE_SCHEMA,
            kind: crate::operation::kinds::RECOVERY.to_owned(),
            module: String::new(),
            created_at: 0,
            details: "{}".to_owned(),
            phase: None,
            cancel_requested_at: None,
            final_state: Some("FutureOrCorruptState".to_owned()),
        },
    )
    .await;
    dbtx.commit_tx().await;

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("undecodable recovery final state must keep balance guard");
    assert_eq!(err.code, crate::ErrorCode::BalanceNotEmpty);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_recovery_read_error_does_not_skip_guards() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    use crate::operation::Driver as _;

    let (db, reads) = crate::db::failing::failing_reads_db();
    let sdk = Sdk::builder()
        .storage(Storage::from_db(db))
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    let attempt = fedimint_core::core::OperationId([90u8; 32]);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;
    plant_v2_note(&sdk, id, 0, 10).await;

    crate::db::write_recovery(&sdk.inner().db, &id, &crate::db::RecoveryRecord { attempt })
        .await
        .expect("recovery record written");
    let done = crate::recovery::RecoveryDriver
        .encode_state(&crate::RecoveryState::Done)
        .expect("done encodes");
    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.insert_entry(
        &crate::db::OperationRecordKey(attempt),
        &crate::db::OperationRecord {
            schema_version: crate::operation::READABLE_STATE_SCHEMA,
            kind: crate::operation::kinds::RECOVERY.to_owned(),
            module: String::new(),
            created_at: 0,
            details: "{}".to_owned(),
            phase: None,
            cancel_requested_at: None,
            final_state: Some(done),
        },
    )
    .await;
    dbtx.commit_tx().await;

    // A storage backend failure reading the recovery record must propagate `Storage`,
    // leaving the federation and its balance intact rather than skipping phase 2.
    reads.fail(true);
    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("backend read error must refuse rather than erase");
    reads.fail(false);

    assert_eq!(err.code, crate::ErrorCode::Storage);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);

    // Once reads recover, the Done recovery no longer bypasses phase 2 and the balance
    // guard refuses the erase.
    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("spendable balance must block erase after Done recovery");
    assert_eq!(err.code, crate::ErrorCode::BalanceNotEmpty);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_client_config_returns_internal() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let config_key = DatabaseKeyPrefix::to_bytes(&fedimint_client::db::ClientConfigKey);
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&config_key, &[0xff, 0xff])
        .await
        .expect("corrupt config inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted client config must return Internal");
    assert_eq!(err.code, crate::ErrorCode::Internal);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_mintv2_config_returns_internal() {
    use fedimint_core::config::ClientModuleConfig;
    use fedimint_core::encoding::DynRawFallback;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(
            0,
            ClientModuleConfig {
                kind: fedimint_mintv2_common::KIND,
                version: fedimint_mintv2_common::MODULE_CONSENSUS_VERSION,
                config: DynRawFallback::Raw {
                    module_instance_id: 0,
                    raw: vec![0xff, 0xff],
                },
            },
        )]),
    )
    .await;

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted mintv2 config must return Internal");
    assert_eq!(err.code, crate::ErrorCode::Internal);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_note_key_returns_internal() {
    use fedimint_core::db::DatabaseRecord;
    use fedimint_mintv2_client::client_db::SpendableNoteKey;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let (module_db, _) = fed_inner.db().with_prefix_module_id(0);
    let mut dbtx = module_db.begin_transaction().await;
    dbtx.raw_insert_bytes(
        &[<SpendableNoteKey as DatabaseRecord>::DB_PREFIX, 0xff, 0xff],
        &[],
    )
    .await
    .expect("corrupt note key inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted note key must return Internal");
    assert_eq!(err.code, crate::ErrorCode::Internal);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_closed_corrupted_active_state_key_returns_internal() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let mut bad_key =
        DatabaseKeyPrefix::to_bytes(&fedimint_client::sm::executor::ActiveStateKeyPrefixBytes);
    bad_key.extend([0xff, 0xff]);
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&bad_key, &[])
        .await
        .expect("corrupt active state key inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted active state key must return Internal");
    assert_eq!(err.code, crate::ErrorCode::Internal);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn forget_quarantined_internal_error_preserves_diagnostic() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    let diagnostic = crate::Diagnostic::new(crate::ErrorCode::Storage, "boom");
    plant_federation(
        &sdk,
        id,
        Some(2),
        crate::db::StoredStatus::Closed,
        FederationStatus::Quarantined {
            diagnostic: diagnostic.clone(),
        },
    )
    .await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let config_key = DatabaseKeyPrefix::to_bytes(&fedimint_client::db::ClientConfigKey);
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&config_key, &[0xff, 0xff])
        .await
        .expect("corrupt config inserted");
    crate::db::commit(dbtx).await.expect("committed");

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("corrupted client config must return Internal");
    assert_eq!(err.code, crate::ErrorCode::Internal);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Quarantined { diagnostic })
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[cfg(not(feature = "v1-modules"))]
#[tokio::test(flavor = "multi_thread")]
async fn forget_without_v1_modules_refuses_v1_config_with_mismatched_generation() {
    use fedimint_core::config::ClientModuleConfig;
    use fedimint_core::core::ModuleKind;
    use fedimint_core::encoding::DynRawFallback;
    use fedimint_core::module::ModuleConsensusVersion;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_federation(
        &sdk,
        id,
        Some(2),
        crate::db::StoredStatus::Closed,
        FederationStatus::Closed,
    )
    .await;
    // Place an unreadable mintv2 module before the v1 mint module to verify the v1 check runs
    // before decoding any module config.
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([
            (
                0,
                ClientModuleConfig {
                    kind: fedimint_mintv2_common::KIND,
                    version: fedimint_mintv2_common::MODULE_CONSENSUS_VERSION,
                    config: DynRawFallback::Raw {
                        module_instance_id: 0,
                        raw: vec![0xff, 0xff],
                    },
                },
            ),
            (
                1,
                ClientModuleConfig {
                    kind: ModuleKind::from_static_str("mint"),
                    version: ModuleConsensusVersion::new(0, 0),
                    config: DynRawFallback::Raw {
                        module_instance_id: 1,
                        raw: vec![],
                    },
                },
            ),
        ]),
    )
    .await;

    let err = sdk
        .forget_federation(&public)
        .await
        .expect_err("v1 module without v1-modules feature must return UnsupportedFederation");
    assert_eq!(err.code, crate::ErrorCode::UnsupportedFederation);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Closed)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn force_forget_closed_with_balance_and_unsettled_send_erases() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;
    plant_v2_note(&sdk, id, 0, 10).await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.insert_entry(
        &crate::db::OperationRecordKey(fedimint_core::core::OperationId([95u8; 32])),
        &crate::db::OperationRecord {
            schema_version: 0,
            kind: crate::operation::kinds::ECASH_SEND.to_string(),
            module: "mintv2".to_string(),
            created_at: 1_000,
            details: "{}".to_string(),
            phase: None,
            cancel_requested_at: None,
            final_state: None,
        },
    )
    .await;
    dbtx.commit_tx().await;

    sdk.force_forget_federation(&public)
        .await
        .expect("force forget erases closed federation with balance and unsettled send");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn force_forget_closed_with_corrupted_client_config_erases() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let config_key = DatabaseKeyPrefix::to_bytes(&fedimint_client::db::ClientConfigKey);
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&config_key, &[0xff, 0xff])
        .await
        .expect("corrupt config inserted");
    crate::db::commit(dbtx).await.expect("committed");

    sdk.force_forget_federation(&public)
        .await
        .expect("force forget erases closed federation with corrupt client config");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn force_forget_quarantined_with_active_operation_erases() {
    use fedimint_client_module::transaction::TRANSACTION_SUBMISSION_MODULE_INSTANCE;
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
    use fedimint_core::encoding::Encodable;

    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_federation(
        &sdk,
        id,
        Some(2),
        crate::db::StoredStatus::Open,
        FederationStatus::Quarantined {
            diagnostic: crate::Error::new(
                crate::ErrorCode::UnsupportedFederation,
                "quarantined for test",
            )
            .into(),
        },
    )
    .await;
    plant_client_config(
        &sdk,
        id,
        BTreeMap::from([(0, mint_v2_module_config(0, AmountUnit::BITCOIN))]),
    )
    .await;

    let fed_inner = sdk.inner().federation_inner(&id).expect("planted");
    let op_tx = fedimint_core::core::OperationId([96u8; 32]);
    let mut state_bytes =
        Encodable::consensus_encode_to_vec(&TRANSACTION_SUBMISSION_MODULE_INSTANCE);
    state_bytes.push(1);
    let state_tx = fedimint_client::sm::executor::ActiveStateKeyBytes {
        operation_id: op_tx,
        module_instance_id: TRANSACTION_SUBMISSION_MODULE_INSTANCE,
        state: state_bytes,
    };
    let meta = fedimint_client_module::sm::ActiveStateMeta {
        created_at: std::time::SystemTime::UNIX_EPOCH,
    };
    let op_log_entry = fedimint_client_module::oplog::OperationLogEntry::new(
        "tx".to_owned(),
        fedimint_client_module::oplog::JsonStringed(serde_json::json!({})),
        None,
    );
    let fed_db = fed_inner.db();
    let mut dbtx = fed_db.begin_transaction().await;
    dbtx.insert_entry(&state_tx, &meta).await;
    dbtx.insert_entry(
        &fedimint_client::db::OperationLogKey {
            operation_id: op_tx,
        },
        &op_log_entry,
    )
    .await;
    dbtx.commit_tx().await;

    sdk.force_forget_federation(&public)
        .await
        .expect("force forget erases quarantined federation with stuck operation");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn force_forget_forgetting_finishes_erase() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_federation(
        &sdk,
        id,
        Some(2),
        crate::db::StoredStatus::Forgetting,
        FederationStatus::Forgetting,
    )
    .await;

    sdk.force_forget_federation(&public)
        .await
        .expect("force forget finishes committed erase");
    assert_eq!(sdk.federation_status(&public), None);
    assert!(sdk.stored_federations().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn force_forget_unknown_is_ok() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let public = crate::FederationId::from_upstream(fedimint_core::config::FederationId::dummy());

    sdk.force_forget_federation(&public)
        .await
        .expect("unknown federation is idempotent");
}

// No test here exercises `force_forget_federation` refusing `Running` because constructing a live
// `ClientHandleArc` requires opening a federation; reviewed by inspection alongside the
// `Recovering` refusal test below (both are rejected before `quiesce()`).
#[tokio::test(flavor = "multi_thread")]
async fn force_forget_refuses_recovering_without_closing() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_federation(
        &sdk,
        id,
        Some(2),
        crate::db::StoredStatus::Open,
        FederationStatus::Recovering,
    )
    .await;

    let err = sdk
        .force_forget_federation(&public)
        .await
        .expect_err("force forget must refuse recovering federation");
    assert_eq!(err.code, crate::ErrorCode::InvalidInput);
    assert_eq!(
        sdk.federation_status(&public),
        Some(FederationStatus::Recovering)
    );
    assert_eq!(sdk.stored_federations().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn force_forget_after_shutdown_returns_federation_closed() {
    let sdk = Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens");
    let id = fedimint_core::config::FederationId::dummy();
    let public = crate::FederationId::from_upstream(id);
    plant_closed_federation(&sdk, id).await;
    sdk.shutdown().await.expect("shutdown succeeds");

    let err = sdk
        .force_forget_federation(&public)
        .await
        .expect_err("force forget after shutdown must return FederationClosed");
    assert_eq!(err.code, crate::ErrorCode::FederationClosed);
}

#[cfg(not(feature = "v1-modules"))]
#[tokio::test(flavor = "multi_thread")]
async fn force_forget_without_v1_modules_refuses_non_forgetting_v1_federation() {
    for (stored, live) in [
        (crate::db::StoredStatus::Closed, FederationStatus::Closed),
        (
            crate::db::StoredStatus::Open,
            FederationStatus::Quarantined {
                diagnostic: crate::Diagnostic::new(
                    crate::ErrorCode::UnsupportedFederation,
                    "v1 unavailable",
                ),
            },
        ),
    ] {
        let sdk = Sdk::builder()
            .storage(Storage::in_memory())
            .build()
            .await
            .expect("an instance opens");
        let id = fedimint_core::config::FederationId::dummy();
        let public = crate::FederationId::from_upstream(id);
        plant_federation(&sdk, id, Some(1), stored, live.clone()).await;

        let err = sdk
            .force_forget_federation(&public)
            .await
            .expect_err("non-forgetting v1 federation must be refused without v1-modules");
        assert_eq!(err.code, crate::ErrorCode::UnsupportedFederation);
        assert_eq!(sdk.federation_status(&public), Some(live));
        assert_eq!(sdk.stored_federations().len(), 1);
    }
}
