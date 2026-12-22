use crate::{ErrorCode, ErrorDetails};

use super::*;

#[test]
fn a_path_is_only_validated_never_touched() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let inside = dir.path().join("not-created-yet");
    let path = inside.to_str().expect("a utf-8 path").to_owned();

    let storage = Storage::at(&path).expect("a valid path is accepted");
    assert_eq!(storage.location(), path);
    assert!(!inside.exists(), "the constructor must not create anything");
}

#[test]
fn an_unusable_path_is_rejected_without_touching_anything() {
    for bad in ["", "with\0nul"] {
        let err = Storage::at(bad).expect_err("an unusable path is refused");
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_location_creates_it() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let inside = dir.path().join("wallet");
    let path = inside.to_str().expect("a utf-8 path").to_owned();

    let opened = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the location is created and locked");
    assert!(inside.exists());
    drop(opened);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_opener_is_refused_and_the_claim_returns_when_the_store_closes() {
    // The whole point of the claim is that two writers can never share one
    // wallet's state, and that a dead holder is not a permanent lockout. The
    // second half is what makes `StorageInUse` mean "genuinely concurrent".
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let first = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the first opener wins");

    // Timed, because what this guards against is not a wrong answer but no answer: the
    // refusal has to come back rather than queue behind the store's own file lock, which
    // waits with no timeout and no error.
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        Storage::at(&path).expect("a valid path").open(),
    )
    .await
    .expect("the second opener answers rather than waiting on the first")
    .expect_err("the second opener is refused");
    assert_eq!(err.code, ErrorCode::StorageInUse);
    match err.detail() {
        Some(ErrorDetails::StorageInUse { location }) => assert_eq!(location, &path),
        other => panic!("expected the location, got {other:?}"),
    }

    drop(first);

    let third = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the claim is reclaimed once the store is closed");
    drop(third);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_waits_for_a_transaction_in_flight_then_frees_the_location() {
    // A transaction that is running when the close starts finishes on an open store: the
    // close waits for it, and only then closes the store and gives the claim back.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let (db, closer) = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the location opens");
    let mut dbtx = db.begin_transaction().await;
    dbtx.raw_insert_bytes(b"key", b"value")
        .await
        .expect("the write lands on the open store");

    let mut closing = tokio::spawn(closer.close());
    tokio::time::timeout(std::time::Duration::from_millis(200), &mut closing)
        .await
        .expect_err("the close waits for the transaction in flight");
    let err = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect_err("the location is still held while the close waits");
    assert_eq!(err.code, ErrorCode::StorageInUse);

    dbtx.commit_tx().await;
    tokio::time::timeout(std::time::Duration::from_secs(10), closing)
        .await
        .expect("the close ends once the transaction does")
        .expect("the close task finishes")
        .expect("the store closes");

    let (reopened, _closer) = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the location is free while the first database is still alive");
    let mut dbtx = reopened.begin_transaction_nc().await;
    assert_eq!(
        dbtx.raw_get_bytes(b"key").await.expect("the read succeeds"),
        Some(b"value".to_vec()),
        "the transaction the close waited for was committed"
    );
    drop(dbtx);
    drop((reopened, db));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_begun_after_close_parks_rather_than_failing() {
    // Fedimint's typed database calls panic on an error from the store, and a panic aborts
    // the host application in a release build, so a closed store must never answer with
    // one: whatever asks for a transaction after the close waits for good instead.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();

    let (db, closer) = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the location opens");
    closer.close().await.expect("the store closes");

    tokio::time::timeout(
        std::time::Duration::from_millis(200),
        db.begin_transaction_nc(),
    )
    .await
    .expect_err("no transaction starts on a closed store");

    let (reopened, _closer) = Storage::at(&path)
        .expect("a valid path")
        .open()
        .await
        .expect("the location is free while the closed database is still alive");
    drop((reopened, db));
}

/// Claims `directory` the way `take_claim` does, and returns the claim together with a second
/// descriptor on the same open file description.
///
/// `try_clone` is `dup`, and a dup shares the open file description, which is exactly what a
/// child process holds between `fork` and `exec`. Dropping the claim while keeping the copy is
/// therefore the situation a process-spawning thread creates, without depending on hitting
/// that window by timing.
fn claim_with_inherited_copy(directory: &std::path::Path) -> (Claim, std::fs::File) {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("LOCK"))
        .expect("the lock file opens");
    let inherited = file.try_clone().expect("the descriptor duplicates");
    let claim = claim_lock_file(file, "held").expect("a free location is claimed");
    (claim, inherited)
}

#[test]
fn a_claim_held_by_an_inherited_descriptor_is_reclaimed_once_it_closes() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (claim, inherited) = claim_with_inherited_copy(dir.path());
    drop(claim);

    // Stands in for the child reaching `exec`, well inside the retry budget.
    let child = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        drop(inherited);
    });

    let reclaimed = take_claim(dir.path(), "reopened")
        .expect("the location comes free once the inherited copy closes");
    drop(reclaimed);
    child.join().expect("the stand-in child finishes");
}

#[test]
fn a_claim_held_past_the_retry_budget_is_still_refused() {
    // The retry covers a child on its way to `exec`; it must not turn into waiting for a
    // holder that stays. A child that forks and never execs is that holder.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().to_str().expect("a utf-8 path").to_owned();
    let (claim, inherited) = claim_with_inherited_copy(dir.path());
    drop(claim);

    let started = std::time::Instant::now();
    let err = take_claim(dir.path(), &path).expect_err("a held location is refused");
    let waited = std::time::Instant::now().duration_since(started);

    assert_eq!(err.code, ErrorCode::StorageInUse);
    match err.detail() {
        Some(ErrorDetails::StorageInUse { location }) => assert_eq!(location, &path),
        other => panic!("expected the location, got {other:?}"),
    }
    assert!(
        waited >= CLAIM_RETRY_BUDGET,
        "refused after {waited:?}, before the budget"
    );
    assert!(
        waited < std::time::Duration::from_secs(5),
        "refused after {waited:?}: the retry is not bounded"
    );
    drop(inherited);
}

#[test]
fn a_lock_failure_other_than_contention_is_reported_at_once() {
    // A file system without advisory locks fails every attempt the same way. Retrying it only
    // delays the answer, and calling it `StorageInUse` sends the caller looking for an opener
    // that does not exist.
    let mut attempts = 0;
    let started = std::time::Instant::now();
    let err = retry_while_contended("unlockable", || {
        attempts += 1;
        Err(std::io::ErrorKind::Unsupported.into())
    })
    .expect_err("a location that cannot be locked is refused");
    let waited = std::time::Instant::now().duration_since(started);

    assert_eq!(err.code, ErrorCode::Storage);
    assert_eq!(
        attempts, 1,
        "a failure that is not contention is not retried"
    );
    assert!(
        waited < CLAIM_RETRY_BUDGET,
        "reported after {waited:?}, not at once"
    );
}

#[test]
fn contention_is_retried_until_the_lock_comes_free() {
    let mut attempts = 0;
    retry_while_contended("contended", || {
        attempts += 1;
        if attempts < 3 {
            Err(std::io::ErrorKind::WouldBlock.into())
        } else {
            Ok(())
        }
    })
    .expect("the lock is taken once the holder lets go");
    assert_eq!(attempts, 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn in_memory_stores_never_contend() {
    // Each value names a store of its own, so two of them are two wallets and
    // neither can report the other as concurrent use.
    let first = Storage::in_memory()
        .open()
        .await
        .expect("an in-memory store opens");
    let second = Storage::in_memory()
        .open()
        .await
        .expect("and so does a second");
    drop((first, second));
}
