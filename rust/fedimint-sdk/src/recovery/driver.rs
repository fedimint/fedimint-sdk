//! The recovery driver: reads one attempt's persisted record and the progress the recovery
//! watcher publishes, and never asks the client itself.

use std::any::Any;

use fedimint_core::core::OperationId;
use fedimint_core::db::{Database, IDatabaseTransactionOpsCoreTyped};
use fedimint_core::util::{BoxFuture, BoxStream};

use super::wire;
use crate::db::{OperationRecord, OperationRecordKey};
use crate::federation::FederationInner;
use crate::operation::Driver;
use crate::{Error, ErrorCode, OperationState, RecoveryProgress, RecoveryState, Result};

/// Observes a seed recovery attempt from its operation record and its published progress.
///
/// Recovery is not a client operation upstream (see the module documentation), so unlike every
/// other driver in this crate, this one has no module call to make and no upstream state machine
/// to fold onto: the attempt's operation record, written by
/// [`FederationInner::record_recovery_attempt`] and completed by the watcher task the recovery
/// flow starts, is the entire source of truth for whether the attempt is running, done or
/// failed. While it runs, [`FederationInner::recovery_progress_of`] is the source of truth for
/// how far it has got, published by that same watcher rather than persisted.
pub(crate) struct RecoveryDriver;

impl Driver<RecoveryState> for RecoveryDriver {
    fn current<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<RecoveryState>> {
        Box::pin(async move { current_state(record, federation.recovery_progress_of(id)) })
    }

    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<RecoveryState>>>> {
        Box::pin(async move {
            // Subscribed to both watches before the record and the progress are read, and
            // neither taken from the caller: a receiver only ever wakes for a change made after
            // it was created, so an ending, or a progress update, landing between the caller's
            // read of `record` and this subscription would otherwise never be seen, and the
            // stream would wait for a second one that never comes.
            let changed = federation.recovery_changed();
            let progress_changed = federation.recovery_progress_changed();
            let db = federation.db();
            let current = match reload_final_state(&db, id).await? {
                Some(state) => state,
                None => current_state(record, progress_of(&progress_changed, id))?,
            };
            // Every other driver's `subscribe` replays an upstream state machine and has to
            // reason about whether resubscribing after a lagged notifier could skip a
            // transition it already produced. This one cannot lose anything that way, because
            // there is no history to replay: the only thing a subscription ever reports is the
            // attempt's record, and its published progress, as they read right now, and every
            // stream this method returns, the first one or a fresh one opened after an earlier
            // stream ended without a final state, starts by reading those same two things and
            // yielding the current reading first. A resubscribe is therefore never a second
            // chance to catch something already missed, it is simply asking the same question
            // again.
            Ok(Box::pin(futures::stream::unfold(
                (changed, progress_changed, db, id, Next::Current(current)),
                |(mut changed, mut progress_changed, db, id, next)| async move {
                    match next {
                        Next::Current(state) => {
                            let after = if state.is_final() {
                                Next::Ended
                            } else {
                                Next::Watching
                            };
                            Some((Ok(state), (changed, progress_changed, db, id, after)))
                        }
                        Next::Watching => loop {
                            tokio::select! {
                                result = changed.changed() => {
                                    if result.is_err() {
                                        // The sender lives on `FederationInner`; it going away
                                        // means the federation itself did, and there is nothing
                                        // left to watch.
                                        return None;
                                    }
                                    match reload_final_state(&db, id).await {
                                        Ok(Some(state)) => {
                                            return Some((
                                                Ok(state),
                                                (changed, progress_changed, db, id, Next::Ended),
                                            ));
                                        }
                                        // Recorded change was not this attempt reaching an
                                        // ending; keep waiting for the one that is.
                                        Ok(None) => continue,
                                        Err(err) => {
                                            return Some((
                                                Err(err),
                                                (changed, progress_changed, db, id, Next::Ended),
                                            ));
                                        }
                                    }
                                }
                                result = progress_changed.changed() => {
                                    if result.is_err() {
                                        return None;
                                    }
                                    match reload_final_state(&db, id).await {
                                        // The attempt ended before this progress update was
                                        // read, so the ending is what belongs here.
                                        Ok(Some(state)) => {
                                            return Some((
                                                Ok(state),
                                                (changed, progress_changed, db, id, Next::Ended),
                                            ));
                                        }
                                        Ok(None) => {
                                            let progress = progress_of(&progress_changed, id);
                                            return Some((
                                                Ok(RecoveryState::Running { progress }),
                                                (
                                                    changed,
                                                    progress_changed,
                                                    db,
                                                    id,
                                                    Next::Watching,
                                                ),
                                            ));
                                        }
                                        Err(err) => {
                                            return Some((
                                                Err(err),
                                                (changed, progress_changed, db, id, Next::Ended),
                                            ));
                                        }
                                    }
                                }
                            }
                        },
                        Next::Ended => None,
                    }
                },
            )) as BoxStream<'static, Result<RecoveryState>>)
        })
    }

    fn same_state(&self, previous: &RecoveryState, next: &RecoveryState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &RecoveryState) -> Result<String> {
        wire::encode_state(state)
    }

    fn decode_state(&self, encoded: &str) -> Result<RecoveryState> {
        wire::decode_state(encoded)
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(
            ErrorCode::Internal,
            "a recovery has no details record",
        ))
    }
}

/// Where a `subscribe` stream stands, threaded through `futures::stream::unfold`.
enum Next {
    /// The state read from the record when the subscription was opened, not yet handed out.
    Current(RecoveryState),
    /// The current state was not final: wait for the attempt's record, or its published
    /// progress, to change.
    Watching,
    /// A final state has already been handed out; nothing more will ever come.
    Ended,
}

/// The state an attempt's record reads as right now, given `progress` as its published
/// progress.
///
/// A missing final state is `Running`, never an error: an attempt with no ending recorded yet is
/// simply still going.
fn current_state(
    record: &OperationRecord,
    progress: Option<RecoveryProgress>,
) -> Result<RecoveryState> {
    match &record.final_state {
        Some(encoded) => wire::decode_state(encoded),
        None => Ok(RecoveryState::Running { progress }),
    }
}

/// `id`'s published progress, read off a receiver already subscribed to it.
fn progress_of(
    receiver: &tokio::sync::watch::Receiver<Option<(OperationId, RecoveryProgress)>>,
    id: OperationId,
) -> Option<RecoveryProgress> {
    (*receiver.borrow()).and_then(|(published, progress)| (published == id).then_some(progress))
}

/// The decoded final state on `id`'s record, or `None` if it has not recorded one yet.
async fn reload_final_state(db: &Database, id: OperationId) -> Result<Option<RecoveryState>> {
    let mut dbtx = db.begin_transaction_nc().await;
    let record = dbtx.get_value(&OperationRecordKey(id)).await;
    drop(dbtx);
    let Some(record) = record else {
        return Err(Error::new(
            ErrorCode::Internal,
            format!("no record for operation {}", id.fmt_full()),
        ));
    };
    match record.final_state {
        Some(encoded) => wire::decode_state(&encoded).map(Some),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests;
