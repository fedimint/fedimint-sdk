use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fedimint_core::db::mem_impl::{MemDatabase, MemTransaction};
use fedimint_core::db::{
    Database, DatabaseError, DatabaseResult, IDatabaseTransactionOps, IDatabaseTransactionOpsCore,
    IRawDatabase, IRawDatabaseTransaction, PrefixStream,
};
use fedimint_core::module::registry::ModuleDecoderRegistry;
use fedimint_core::{apply, async_trait_maybe_send};

/// The shared switch a [`FailingCommitsDb`] transaction consults when it commits.
#[derive(Debug, Clone, Default)]
pub(crate) struct CommitFailures(Arc<AtomicBool>);

impl CommitFailures {
    /// Turns commit failures on (`true`) or back off (`false`).
    pub(crate) fn fail(&self, on: bool) {
        self.0.store(on, Ordering::SeqCst);
    }

    fn is_on(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A raw database over in-memory storage whose commits or reads fail while their switch is on.
#[derive(Debug)]
struct FailingCommitsDb {
    inner: MemDatabase,
    commits: CommitFailures,
    reads: CommitFailures,
}

#[apply(async_trait_maybe_send!)]
impl IRawDatabase for FailingCommitsDb {
    type Transaction<'a> = FailingCommitsTransaction<'a>;

    async fn begin_transaction<'a>(&'a self) -> Self::Transaction<'a> {
        FailingCommitsTransaction {
            inner: self.inner.begin_transaction().await,
            commits: self.commits.clone(),
            reads: self.reads.clone(),
        }
    }

    fn checkpoint(&self, backup_path: &Path) -> DatabaseResult<()> {
        self.inner.checkpoint(backup_path)
    }
}

/// The transaction type of [`FailingCommitsDb`]. Every op delegates to the wrapped in-memory
/// transaction unless its failure switch is active.
#[derive(Debug)]
struct FailingCommitsTransaction<'a> {
    inner: MemTransaction<'a>,
    commits: CommitFailures,
    reads: CommitFailures,
}

#[apply(async_trait_maybe_send!)]
impl IDatabaseTransactionOpsCore for FailingCommitsTransaction<'_> {
    async fn raw_insert_bytes(
        &mut self,
        key: &[u8],
        value: &[u8],
    ) -> DatabaseResult<Option<Vec<u8>>> {
        self.inner.raw_insert_bytes(key, value).await
    }

    async fn raw_get_bytes(&mut self, key: &[u8]) -> DatabaseResult<Option<Vec<u8>>> {
        if self.reads.is_on() {
            return Err(DatabaseError::backend(std::io::Error::other(
                "read failures are switched on for this test",
            )));
        }
        self.inner.raw_get_bytes(key).await
    }

    async fn raw_remove_entry(&mut self, key: &[u8]) -> DatabaseResult<Option<Vec<u8>>> {
        self.inner.raw_remove_entry(key).await
    }

    async fn raw_find_by_prefix(&mut self, key_prefix: &[u8]) -> DatabaseResult<PrefixStream<'_>> {
        self.inner.raw_find_by_prefix(key_prefix).await
    }

    async fn raw_find_by_prefix_sorted_descending(
        &mut self,
        key_prefix: &[u8],
    ) -> DatabaseResult<PrefixStream<'_>> {
        self.inner
            .raw_find_by_prefix_sorted_descending(key_prefix)
            .await
    }

    async fn raw_find_by_range(&mut self, range: Range<&[u8]>) -> DatabaseResult<PrefixStream<'_>> {
        self.inner.raw_find_by_range(range).await
    }

    async fn raw_remove_by_prefix(&mut self, key_prefix: &[u8]) -> DatabaseResult<()> {
        self.inner.raw_remove_by_prefix(key_prefix).await
    }
}

impl IDatabaseTransactionOps for FailingCommitsTransaction<'_> {}

#[apply(async_trait_maybe_send!)]
impl IRawDatabaseTransaction for FailingCommitsTransaction<'_> {
    async fn commit_tx(self) -> DatabaseResult<()> {
        if self.commits.is_on() {
            return Err(DatabaseError::backend(std::io::Error::other(
                "commit failures are switched on for this test",
            )));
        }
        self.inner.commit_tx().await
    }
}

/// A fresh in-memory [`Database`] plus the handle that can make its commits fail.
///
/// Commits succeed until [`CommitFailures::fail`] turns the switch on, and succeed again
/// once it is turned back off.
pub(crate) fn failing_commits_db() -> (Database, CommitFailures) {
    let commits = CommitFailures::default();
    let raw = FailingCommitsDb {
        inner: MemDatabase::new(),
        commits: commits.clone(),
        reads: CommitFailures::default(),
    };
    (
        Database::new(raw, ModuleDecoderRegistry::default()),
        commits,
    )
}

/// A fresh in-memory [`Database`] plus the handle that can make its point reads fail.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn failing_reads_db() -> (Database, CommitFailures) {
    let reads = CommitFailures::default();
    let raw = FailingCommitsDb {
        inner: MemDatabase::new(),
        commits: CommitFailures::default(),
        reads: reads.clone(),
    };
    (Database::new(raw, ModuleDecoderRegistry::default()), reads)
}

mod tests;
