use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn commits_fail_only_while_the_switch_is_on() {
    let (db, failures) = failing_commits_db();

    // Off by default: a commit succeeds and the write reads back.
    let mut dbtx = db.begin_transaction().await;
    dbtx.raw_insert_bytes(b"key", b"first")
        .await
        .expect("insert");
    dbtx.commit_tx_result()
        .await
        .expect("commit succeeds while off");
    let mut dbtx = db.begin_transaction_nc().await;
    assert_eq!(
        dbtx.raw_get_bytes(b"key").await.expect("read"),
        Some(b"first".to_vec())
    );
    drop(dbtx);

    // On: the commit fails and the write is not persisted.
    failures.fail(true);
    let mut dbtx = db.begin_transaction().await;
    dbtx.raw_insert_bytes(b"key", b"second")
        .await
        .expect("insert");
    dbtx.commit_tx_result()
        .await
        .expect_err("commit fails while on");
    let mut dbtx = db.begin_transaction_nc().await;
    assert_eq!(
        dbtx.raw_get_bytes(b"key").await.expect("read"),
        Some(b"first".to_vec()),
        "the failed commit must not have changed the stored value"
    );
    drop(dbtx);

    // Off again: commits succeed once more.
    failures.fail(false);
    let mut dbtx = db.begin_transaction().await;
    dbtx.raw_insert_bytes(b"key", b"third")
        .await
        .expect("insert");
    dbtx.commit_tx_result()
        .await
        .expect("commit succeeds again once off");
    let mut dbtx = db.begin_transaction_nc().await;
    assert_eq!(
        dbtx.raw_get_bytes(b"key").await.expect("read"),
        Some(b"third".to_vec())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn autocommit_reports_the_commit_error_after_its_retries_are_exhausted() {
    // This is the path the SDK's own writes go through: `autocommit` retries a failed
    // commit, backing off between attempts, until `max_attempts` is reached and then
    // reports the last commit error. `Some(2)` keeps this test's total backoff small: the
    // delay before each retry is `(2^attempt * 10).min(1000)` ms, jittered up to 2x, so
    // two attempts wait roughly 20-40ms between them.
    let (db, failures) = failing_commits_db();
    failures.fail(true);

    let result = db
        .autocommit::<_, _, ()>(
            |dbtx, _| {
                Box::pin(async move {
                    dbtx.raw_insert_bytes(b"key", b"value")
                        .await
                        .expect("insert");
                    Ok(())
                })
            },
            Some(2),
        )
        .await;

    match result {
        Err(fedimint_core::db::AutocommitError::CommitFailed { attempts, .. }) => {
            assert_eq!(attempts, 2, "autocommit retries until max_attempts");
        }
        other => {
            panic!("expected a commit failure after exhausting retries, got {other:?}")
        }
    }
}
