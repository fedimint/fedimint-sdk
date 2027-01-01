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
async fn seedless_open_can_browse_and_initialize_once() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let storage = || Storage::at(dir.path().to_str().unwrap()).unwrap();
    let sdk = Sdk::builder().storage(storage()).build().await.unwrap();
    assert!(!sdk.has_mnemonic());
    assert!(crate::db::is_empty(&sdk.inner().db).await.unwrap());
    assert_eq!(
        sdk.export_mnemonic()
            .err()
            .expect("seedless export fails")
            .code,
        crate::ErrorCode::MnemonicRequired
    );
    let discovered = sdk
        .discover_federations(crate::DiscoverySource::Dev)
        .await
        .unwrap();
    assert!(!discovered.is_empty());
    assert_eq!(
        sdk.join(&discovered[0].invite).await.unwrap_err().code,
        crate::ErrorCode::MnemonicRequired
    );
    assert_eq!(
        sdk.recover(&discovered[0].invite).await.unwrap_err().code,
        crate::ErrorCode::MnemonicRequired
    );
    assert!(crate::db::is_empty(&sdk.inner().db).await.unwrap());

    let stored = mnemonic(ONE);
    sdk.set_mnemonic(&stored).await.unwrap();
    assert!(sdk.has_mnemonic());
    sdk.set_mnemonic(&stored).await.unwrap();
    assert_eq!(sdk.export_mnemonic().unwrap().words(), stored.words());
    sdk.shutdown().await.unwrap();
    assert_eq!(
        sdk.set_mnemonic(&stored).await.unwrap_err().code,
        crate::ErrorCode::FederationClosed
    );

    let reopened = Sdk::builder().storage(storage()).build().await.unwrap();
    assert_eq!(reopened.export_mnemonic().unwrap().words(), stored.words());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_seed_is_hidden_until_commit_and_initializers_wait_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let storage = || Storage::at(dir.path().to_str().unwrap()).unwrap();
    let sdk = std::sync::Arc::new(Sdk::builder().storage(storage()).build().await.unwrap());
    let gate = sdk
        .inner()
        .closer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .hold_next_commit(false);
    let writer = sdk.clone();
    let first = tokio::spawn(async move { writer.set_mnemonic(&mnemonic(ONE)).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered())
        .await
        .unwrap();
    assert!(
        !sdk.has_mnemonic(),
        "uncommitted seed must not be published"
    );
    assert_eq!(
        sdk.export_mnemonic()
            .err()
            .expect("seed not published")
            .code,
        crate::ErrorCode::MnemonicRequired
    );
    assert!(crate::db::is_empty(&sdk.inner().db).await.unwrap());

    // Poll the worker itself. Its first await is the lifecycle lock, whereas
    // polling set_mnemonic alone only spawns a task and waits for its reply.
    assert!(sdk.inner().lifecycle.try_lock().is_err());
    let second = sdk.inner().initialize_mnemonic(mnemonic(TWO));
    tokio::pin!(second);
    assert!(futures::poll!(&mut second).is_pending());
    assert!(!sdk.has_mnemonic());
    gate.release();
    first.await.unwrap().unwrap();
    assert_eq!(
        second.await.unwrap_err().code,
        crate::ErrorCode::SeedMismatch
    );
    assert_eq!(
        sdk.export_mnemonic().unwrap().words(),
        mnemonic(ONE).words()
    );
    sdk.shutdown().await.unwrap();
    let reopened = Sdk::builder().storage(storage()).build().await.unwrap();
    assert_eq!(
        reopened.export_mnemonic().unwrap().words(),
        mnemonic(ONE).words()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_seed_commit_can_retry_and_reopen_with_only_the_retry_seed() {
    let dir = tempfile::tempdir().unwrap();
    let storage = || Storage::at(dir.path().to_str().unwrap()).unwrap();
    let sdk = std::sync::Arc::new(Sdk::builder().storage(storage()).build().await.unwrap());
    let gate = sdk
        .inner()
        .closer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .hold_next_commit(true);
    let writer = sdk.clone();
    let first = tokio::spawn(async move { writer.set_mnemonic(&mnemonic(ONE)).await });
    tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered())
        .await
        .unwrap();
    assert!(!sdk.has_mnemonic());
    gate.release();
    assert_eq!(
        first.await.unwrap().unwrap_err().code,
        crate::ErrorCode::Storage
    );
    assert!(!sdk.has_mnemonic());
    assert_eq!(
        sdk.export_mnemonic()
            .err()
            .expect("seed not published")
            .code,
        crate::ErrorCode::MnemonicRequired
    );
    assert!(crate::db::is_empty(&sdk.inner().db).await.unwrap());
    sdk.set_mnemonic(&mnemonic(TWO)).await.unwrap();
    assert_eq!(
        sdk.export_mnemonic().unwrap().words(),
        mnemonic(TWO).words()
    );
    sdk.shutdown().await.unwrap();
    let reopened = Sdk::builder().storage(storage()).build().await.unwrap();
    assert_eq!(
        reopened.export_mnemonic().unwrap().words(),
        mnemonic(TWO).words()
    );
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
    assert_eq!(
        sdk.export_mnemonic().unwrap().words(),
        mnemonic(ONE).words()
    );
    assert!(sdk.stored_federations().is_empty());
    drop(sdk);

    let reopened = Sdk::builder()
        .storage(Storage::at(&path).expect("a valid path"))
        .build()
        .await
        .expect("the stored seed is used when none is supplied");
    assert_eq!(
        reopened.export_mnemonic().unwrap().words(),
        mnemonic(ONE).words()
    );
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
    assert_eq!(
        reopened.export_mnemonic().unwrap().words(),
        mnemonic(ONE).words()
    );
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

    for supplied in [None, Some(mnemonic(ONE))] {
        let mut builder = Sdk::builder().storage(Storage::at(&path).expect("a valid path"));
        if let Some(seed) = supplied {
            builder = builder.mnemonic(seed);
        }
        let err = builder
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

    for supplied in [None, Some(mnemonic(ONE))] {
        let mut builder = Sdk::builder().storage(Storage::at(&path).expect("a valid path"));
        if let Some(seed) = supplied {
            builder = builder.mnemonic(seed);
        }
        let err = builder
            .build()
            .await
            .expect_err("an unreadable seed is refused");
        assert_eq!(err.code, crate::ErrorCode::StorageOrphaned);
        match err.detail() {
            Some(ErrorDetails::StorageOrphaned { seed_present, .. }) => {
                assert!(seed_present)
            }
            other => panic!("expected the orphan detail, got {other:?}"),
        }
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
        assert_eq!(
            sdk.export_mnemonic().unwrap().words(),
            mnemonic(phrase).words()
        );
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
    assert_eq!(
        sdk.export_mnemonic().unwrap().words(),
        mnemonic(ONE).words()
    );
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
    if !sdk.has_mnemonic() {
        sdk.set_mnemonic(&mnemonic(ONE)).await.unwrap();
    }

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

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_setup_publishes_an_already_committed_seed() {
    let dir = tempfile::tempdir().unwrap();
    let storage = || Storage::at(dir.path().to_str().unwrap()).unwrap();
    let sdk = Sdk::builder().storage(storage()).build().await.unwrap();
    let gate = sdk
        .inner()
        .closer
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .hold_commit_after_persist();
    let seed = mnemonic(ONE);
    let mut request = Box::pin(sdk.set_mnemonic(&seed));
    assert!(futures::poll!(&mut request).is_pending());
    tokio::time::timeout(std::time::Duration::from_secs(5), gate.entered())
        .await
        .unwrap();
    assert!(
        !crate::db::is_empty(&sdk.inner().db).await.unwrap(),
        "seed is durable"
    );
    assert!(!sdk.has_mnemonic(), "publication is held after commit");
    drop(request);
    gate.release();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !sdk.has_mnemonic() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cancelled caller must not cancel publication");
    assert_eq!(sdk.export_mnemonic().unwrap().words(), seed.words());
    sdk.shutdown().await.unwrap();
    let reopened = Sdk::builder().storage(storage()).build().await.unwrap();
    assert_eq!(reopened.export_mnemonic().unwrap().words(), seed.words());
}
