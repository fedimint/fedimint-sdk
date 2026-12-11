//! How an on-chain deposit becomes an operation.
//!
//! A wallet module announces a payment it has found and started claiming with an entry in the
//! client's event log. The pass in this file reads those entries and sees to it that each
//! deposit announced has its record, and it is what a deposit subscription waits on. For the v1
//! module the announcement is the only thing a record is ever written from. A walletv2 claim
//! also has a log entry of its own that names the payment, so reconciliation can write its
//! record from that as well. A deposit address that was only handed out is announced by
//! nothing, so it never has a record.
//!
//! # What a record holds
//!
//! A record is written once, when the deposit is found, with the address, the transaction and
//! the amount that arrived, and those stay as written. What changes afterwards is the fee and
//! the credit, filled in once the claim has credited the deposit, and on walletv2 the claim the
//! record follows and the position its search for another one starts from. The final state is
//! recorded the first time the deposit is seen to have ended, and a record without one counts as
//! a claim in progress, which the erase guard refuses on.
//!
//! # What identifies a deposit
//!
//! On the v1 module it is the operation the paid address was allocated under. The module claims
//! every payment to an address under that one operation, so the first payment announced is the
//! deposit, and a later payment to the same address gets no record (fedimint/fedimint#8123).
//!
//! On walletv2 it is the output that paid the address. The module can claim an output more than
//! once, each time under an operation of its own, and the deposit keeps the id of the claim its
//! record was written for. No two records name one output: a running federation makes the check
//! that none does and the write of a new one under one lock.
//!
//! # Positions in the event log
//!
//! Three positions in the client's event log are kept, each naming the next entry to read. They
//! are positions in the log the client never trims, which only grows and where an entry keeps
//! its place.
//!
//! - The pass's own, stored under [`DepositCursorKey`]. Every entry before it has been read, and
//!   it only moves forward. It is stored after the records of the entries it passes, so a pass
//!   that was interrupted reads some entries again and never skips one. An entry read again
//!   finds its record there and writes nothing.
//! - A subscription's, kept in memory. It starts at the end of the log as it stood when the
//!   subscription was opened, and moves past a deposit only once that deposit's operation was
//!   built to be handed out.
//! - A walletv2 record's, where the search for another claim of its deposit starts. It is
//!   stored with the claim the record follows, and a stream waiting for another claim keeps its
//!   own in memory, further along. See [`v2::Link`].

use std::collections::HashSet;
use std::sync::Arc;

use fedimint_client::Client;
use fedimint_core::core::OperationId;
use fedimint_core::db::{Database, IDatabaseTransactionOpsCoreTyped};
use fedimint_eventlog::{DBTransactionEventLogExt as _, EventLogId};
use futures::StreamExt as _;

#[cfg(feature = "v1-modules")]
use super::v1;
use super::{internal, v2};
use crate::db::{DepositCursorKey, OperationRecordKeyPrefix};
use crate::federation::FederationInner;
use crate::operation::kinds;
use crate::{Error, ErrorCode, OnchainReceiveState, Operation, Result};

/// Brings this federation's deposit records up to date with what its wallet has found.
///
/// Reads the event log from where the previous pass stopped and writes a record for every
/// deposit announced since. It runs when a federation comes up and before activity is listed, so
/// a deposit found while nothing was subscribed has its record by the time anything looks for
/// it. A pass over a log that has not grown since the last one writes nothing.
///
/// # Errors
///
/// [`Storage`](crate::ErrorCode::Storage) if a record or the position cannot be committed.
pub(crate) async fn pick_up_deposits(federation: &Arc<FederationInner>) -> Result<()> {
    let db = federation.db();
    let from = db
        .begin_transaction_nc()
        .await
        .get_value(&DepositCursorKey)
        .await
        .unwrap_or(0);
    let (_, reached) = scan(federation, from, |_| false).await?;
    if reached == from {
        return Ok(());
    }
    remember(&db, reached).await
}

/// Whether a wallet module's log entry is one that must be left without a record of its own.
///
/// Two kinds are. A v1 `Deposit` entry is written when an address is handed out, before
/// anything is paid: the deposit it may become gets its record from the wallet's announcement
/// instead (see [`pick_up_deposits`]), which names the transaction the entry does not. And a
/// walletv2 `Receive` entry for an output another deposit record already names is another claim
/// of that same deposit: the module claims an output again when the federation rejects a claim,
/// and can do so when the wallet restarts while a claim of an output that is still unspent is
/// pending. The deposit keeps its one record, which follows whichever claim is live.
pub(crate) async fn log_entry_is_not_an_operation(
    federation: &FederationInner,
    id: OperationId,
    module: &str,
    meta: &serde_json::Value,
) -> bool {
    match module {
        #[cfg(feature = "v1-modules")]
        "wallet" => v1::is_address_allocation(meta),
        "walletv2" => {
            let Some(paid) = v2::paid_by(meta) else {
                return false;
            };
            let db = federation.db();
            let mut dbtx = db.begin_transaction_nc().await;
            let mut records = dbtx.find_by_prefix(&OperationRecordKeyPrefix).await;
            while let Some((key, record)) = records.next().await {
                if key.0 != id
                    && record.kind == kinds::ONCHAIN_RECEIVE
                    && record.module == module
                    && v2::names(&record.details, &paid)
                {
                    return true;
                }
            }
            false
        }
        _ => false,
    }
}

/// The state behind an [`OnchainDeposits`](crate::OnchainDeposits).
pub(super) struct Subscription {
    federation: Arc<FederationInner>,
    cursor: tokio::sync::Mutex<Cursor>,
}

/// Where a deposit subscription has got to.
struct Cursor {
    /// The event-log position the next walk starts from.
    position: u64,
    /// Ticks whenever the client logs an event.
    added: tokio::sync::watch::Receiver<()>,
    /// The deposits already handed out. A v1 address paid by two outputs of one transaction is
    /// announced once per output under the one operation, and this is what hands it out once.
    announced: HashSet<OperationId>,
    /// Whether the deposits announced before this subscription was opened have their records.
    caught_up: bool,
}

impl core::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OnchainDeposits")
            .field("federation", &self.federation.id)
            .finish()
    }
}

impl Subscription {
    /// A subscription that starts at the end of `client`'s event log as it stands now.
    pub(super) async fn open(federation: Arc<FederationInner>, client: &Client) -> Subscription {
        let added = client.log_event_added_rx();
        let position = u64::from(client.get_next_event_log_id().await);
        Subscription::starting_at(federation, position, added)
    }

    /// The next deposit announced at or after this subscription's position.
    ///
    /// # Errors
    ///
    /// [`FederationClosed`](ErrorCode::FederationClosed) once the federation stops running,
    /// [`Storage`](ErrorCode::Storage), and [`Internal`](ErrorCode::Internal).
    pub(super) async fn next(&self) -> Result<Operation<OnchainReceiveState>> {
        self.federation.until_shut_down(self.next_now()).await
    }

    /// [`next`](Self::next), without the race against shutdown.
    async fn next_now(&self) -> Result<Operation<OnchainReceiveState>> {
        let mut cursor = self.cursor.lock().await;
        let mut closed = self.federation.closed();
        loop {
            if *closed.borrow_and_update() {
                return Err(not_running());
            }
            self.federation.ensure_open()?;
            if !cursor.caught_up {
                // A deposit announced before this subscription was opened may have no record
                // yet, and gets one before anything announced later is read. The walletv2
                // module can claim a deposit more than once, and the record the deposit already
                // has is what tells another claim of it from a new deposit.
                pick_up_deposits(&self.federation).await?;
                cursor.caught_up = true;
            }
            // Marked unchanged before the walk, not after: an event logged while the walk is
            // still reading has to wake the wait below, or it would sit unnoticed until some
            // later, unrelated event did.
            cursor.added.mark_unchanged();
            let from = cursor.position;
            let announced = &cursor.announced;
            let (found, reached) =
                scan(&self.federation, from, |id| !announced.contains(&id)).await?;
            if let Some(id) = found {
                // The handle is built before the cursor moves: if this fails, or this future is
                // dropped while it runs, the next call finds the same deposit again.
                let operation = operation_of(&self.federation, id).await?;
                cursor.position = reached;
                cursor.announced.insert(id);
                return Ok(operation);
            }
            cursor.position = reached;
            tokio::select! {
                changed = cursor.added.changed() => {
                    if changed.is_err() {
                        // The client the receiver came from is gone. A federation still running
                        // has had its client replaced, and the successor's receiver takes over;
                        // one that is not answers `FederationClosed` here.
                        let client = self.federation.client(false).await?;
                        cursor.added = client.log_event_added_rx();
                    }
                }
                _ = closed.changed() => {}
            }
        }
    }

    /// A subscription that starts at `position` and is woken by `added`.
    fn starting_at(
        federation: Arc<FederationInner>,
        position: u64,
        added: tokio::sync::watch::Receiver<()>,
    ) -> Subscription {
        Subscription {
            federation,
            cursor: tokio::sync::Mutex::new(Cursor {
                position,
                added,
                announced: HashSet::new(),
                caught_up: false,
            }),
        }
    }
}

/// Walks the event log from `from`, writing a record for every deposit it announces, and stops
/// at the first one `wanted` accepts.
///
/// Returns that deposit, if there was one, and the position the next walk starts from: just past
/// the deposit's own entry, or the end of the log.
async fn scan(
    federation: &Arc<FederationInner>,
    from: u64,
    mut wanted: impl FnMut(OperationId) -> bool,
) -> Result<(Option<OperationId>, u64)> {
    let db = federation.db();
    let mut position = from;
    loop {
        let page = db
            .begin_transaction_nc()
            .await
            .get_event_log(Some(EventLogId::LOG_START.saturating_add(position)), PAGE)
            .await;
        if page.is_empty() {
            return Ok((None, position));
        }
        for entry in &page {
            position = u64::from(entry.id().saturating_add(1));
            #[cfg(feature = "v1-modules")]
            let deposit = if let Some(found) = v2::deposit_found(entry) {
                v2::adopt(federation, found).await?
            } else if let Some(found) = v1::deposit_found(entry) {
                v1::adopt(federation, &found).await?
            } else {
                None
            };
            #[cfg(not(feature = "v1-modules"))]
            let deposit = if let Some(found) = v2::deposit_found(entry) {
                v2::adopt(federation, found).await?
            } else {
                None
            };
            if let Some(id) = deposit
                && wanted(id)
            {
                return Ok((Some(id), position));
            }
        }
    }
}

/// How many event log entries one read takes.
const PAGE: u64 = 64;

/// Stores `reached` as the position the next pass starts from, unless a later one is stored
/// already: a pass that started earlier and finished later must not undo the progress of one
/// that overtook it.
async fn remember(db: &Database, reached: u64) -> Result<()> {
    db.autocommit(
        |dbtx, _| {
            Box::pin(async move {
                let stored = dbtx.get_value(&DepositCursorKey).await.unwrap_or(0);
                if stored < reached {
                    dbtx.insert_entry(&DepositCursorKey, &reached).await;
                }
                Ok::<_, core::convert::Infallible>(())
            })
        },
        Some(100),
    )
    .await
    .map_err(crate::db::storage_error)
}

/// The typed handle for a deposit whose record was just written or found.
async fn operation_of(
    federation: &Arc<FederationInner>,
    id: OperationId,
) -> Result<Operation<OnchainReceiveState>> {
    federation
        .operation(id)
        .await?
        .and_then(|operation| operation.as_onchain_receive())
        .ok_or_else(|| {
            internal(format!(
                "the deposit recorded as operation {} could not be read back",
                id.fmt_full()
            ))
        })
}

fn not_running() -> Error {
    Error::new(
        ErrorCode::FederationClosed,
        "this federation is not running",
    )
}

// At file scope rather than inside `mod tests`, because a `mod tests` is private to its own
// file and the erase guard's own tests (`src/sdk.rs`) plant a deposit too.
#[cfg(all(test, not(target_family = "wasm")))]
pub(crate) mod fixtures;

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;
