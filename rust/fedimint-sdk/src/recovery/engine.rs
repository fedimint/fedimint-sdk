//! What the SDK does around the underlying client's own recovery: the records it keeps, the
//! watcher that learns when a rescan ends and forwards its progress, the client swap that makes
//! a recovered wallet usable, and the wait that settles an attempt once what the rescan found has
//! actually landed in it.

use std::collections::BTreeMap;
use std::sync::Arc;

use fedimint_client::ClientHandleArc;
use fedimint_client::error::RecoveryError;
use fedimint_client_module::module::recovery::RecoveryProgress as UpstreamRecoveryProgress;
use fedimint_core::core::{ModuleInstanceId, OperationId as UpstreamOperationId};
use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
use fedimint_core::util::FmtCompact as _;
use futures::{FutureExt as _, StreamExt as _};

use super::wire;
use crate::db::{OperationRecord, OperationRecordKey, RecoveryRecord};
use crate::federation::FederationInner;
use crate::operation::OperationInner;
use crate::sdk::SdkInner;
use crate::{FederationStatus, RecoveryProgress, RecoveryState, Result};

/// What is known about a federation's attempt before its client is opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttemptOnFile {
    /// The root record names an attempt with no operation record: the crash window between the
    /// underlying client's own commit and this SDK's write of it.
    None,
    /// The operation record exists and has not recorded a final state.
    Running,
    /// The operation record's final state decodes as done.
    Done,
    /// The operation record's final state decodes as failed.
    Failed {
        /// Why the attempt stopped.
        reason: String,
    },
    /// The operation record's final state could not be decoded by this build, so whether the
    /// recovery finished is unknown.
    Unknown {
        /// The decode error's own text.
        reason: String,
    },
}

/// What to do about the attempt before the underlying open is invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreOpen {
    /// The attempt is already durable and current: nothing to do before the open.
    Keep,
    /// The root record names an attempt whose operation record is missing; write it, under the
    /// same id, before the open runs.
    RecordMissing,
    /// The last attempt stopped; mint a fresh one before the open runs.
    Mint,
}

/// The pre-open rule from the plan's fixed decisions, as a pure function.
pub(crate) fn plan_pre_open(on_file: &AttemptOnFile) -> PreOpen {
    match on_file {
        AttemptOnFile::None => PreOpen::RecordMissing,
        AttemptOnFile::Running | AttemptOnFile::Done | AttemptOnFile::Unknown { .. } => {
            PreOpen::Keep
        }
        AttemptOnFile::Failed { .. } => PreOpen::Mint,
    }
}

fn decode_attempt_state(op_record: Option<OperationRecord>) -> AttemptOnFile {
    let Some(op_record) = op_record else {
        return AttemptOnFile::None;
    };
    let Some(encoded) = op_record.final_state else {
        return AttemptOnFile::Running;
    };
    match wire::decode_state(&encoded) {
        Ok(RecoveryState::Running { .. }) => AttemptOnFile::Running,
        Ok(RecoveryState::Done) => AttemptOnFile::Done,
        Ok(RecoveryState::Failed { reason }) => AttemptOnFile::Failed { reason },
        // Keep `Unknown` separate from `Failed` so a failed reopen never replaces an unreadable
        // record with `final_state: None` and bypasses forget guards on a completed wallet.
        Err(err) => AttemptOnFile::Unknown {
            reason: err.message,
        },
    }
}

/// The attempt's state on file, from the root record and the attempt's operation record.
pub(crate) async fn attempt_on_file(
    sdk: &SdkInner,
    federation: &FederationInner,
) -> Result<Option<(RecoveryRecord, AttemptOnFile)>> {
    let Some(record) = crate::db::read_recovery(&sdk.db, &federation.id).await? else {
        return Ok(None);
    };
    let on_file = decode_attempt_state(read_attempt_record(federation, record.attempt).await);
    Ok(Some((record, on_file)))
}

/// Whether `federation` still has a known-unfinished recovery on file.
///
/// Storage backend errors are propagated so a transient read failure never bypasses erase guards.
/// Undecodable recovery or attempt records, or an undecodable `final_state`, return `Ok(false)` so
/// phase-2 erase guards stay enforced rather than risking erasure of a wallet whose recovery may
/// already have finished.
pub(crate) async fn has_unfinished_recovery(
    sdk: &SdkInner,
    federation: &FederationInner,
) -> Result<bool> {
    let record = match crate::db::read_recovery_record(&sdk.db, &federation.id).await? {
        crate::db::RawRecord::Absent | crate::db::RawRecord::Unreadable(_) => return Ok(false),
        crate::db::RawRecord::Decoded(record) => record,
    };
    let db = federation.db();
    let mut dbtx = db.begin_transaction_nc().await;
    let op_record =
        match crate::db::read_raw_record(&mut dbtx, &OperationRecordKey(record.attempt)).await? {
            crate::db::RawRecord::Absent => return Ok(true),
            crate::db::RawRecord::Unreadable(_) => return Ok(false),
            crate::db::RawRecord::Decoded(op_record) => op_record,
        };
    let Some(encoded) = op_record.final_state else {
        return Ok(true);
    };
    Ok(matches!(
        wire::decode_state(&encoded),
        Ok(RecoveryState::Running { .. } | RecoveryState::Failed { .. })
    ))
}

/// Applies the pre-open rule, durably, before the underlying open is invoked. Returns the
/// attempt id the open runs under, or `None` for a federation with no recovery record.
pub(crate) async fn prepare_open(
    sdk: &SdkInner,
    federation: &FederationInner,
) -> Result<Option<UpstreamOperationId>> {
    let Some((record, on_file)) = attempt_on_file(sdk, federation).await? else {
        return Ok(None);
    };
    match plan_pre_open(&on_file) {
        PreOpen::Keep => Ok(Some(record.attempt)),
        PreOpen::RecordMissing => {
            federation.record_recovery_attempt(record.attempt).await?;
            Ok(Some(record.attempt))
        }
        PreOpen::Mint => new_attempt(sdk, federation).await.map(Some),
    }
}

/// Reconciles the attempt with what the freshly opened client says, publishes the status that
/// follows, and starts the watcher when the rescan is still running. `attempt` is
/// `prepare_open`'s answer.
///
/// `client` is the caller's last handle to the client, taken by value so that a swap made here
/// finds nothing else holding it. The status is set here, and set before the watcher spawns,
/// because the watcher's own close-watch reads it: a federation still marked closed from its
/// construction would end the watch before the rescan had started.
///
/// Like [`finish`], this runs under the lifecycle mutex, or inside the build before any handle
/// exists to contend for it.
///
/// Returns the attempt id that `after_open` actually tracks, which differs from `attempt` only
/// when an undecodable `final_state` is replaced after the client confirms recovery still needs
/// tracking.
pub(crate) async fn after_open(
    sdk: &Arc<SdkInner>,
    federation: &Arc<FederationInner>,
    client: ClientHandleArc,
    attempt: Option<UpstreamOperationId>,
) -> Option<UpstreamOperationId> {
    let Some(attempt) = attempt else {
        federation.set_status(FederationStatus::Running);
        return None;
    };
    if client.has_pending_recoveries() {
        let attempt = mint_if_unknown(sdk, federation, attempt).await;
        federation.set_status(FederationStatus::Recovering);
        watch(sdk.clone(), federation.clone(), client, attempt);
        return Some(attempt);
    }
    // A rescan that ended between the client's construction and here reports nothing pending,
    // but a module it held back for the duration (a v1 mint) is still out of the registry
    // until the next build: the same swap the watcher would have made is made now.
    if !client.all_modules_usable() {
        drop(client);
        let attempt = mint_if_unknown(sdk, federation, attempt).await;
        // A federation brought up at startup was built closed, and a settle only concludes on
        // an open one.
        federation.set_status(FederationStatus::Recovering);
        finish(sdk, federation, attempt).await;
        return Some(attempt);
    }
    // The client's own durable state already corroborates that the rescan is over, but not that
    // what it found has landed: `Done` still waits for that. If the attempt's record has not
    // caught up yet (the crash window between the client's own commit and this SDK's write), it
    // is settled here exactly as the watcher's own completion is, since nothing else starts a
    // watcher for an attempt whose client already reports nothing pending.
    if read_attempt_record(federation, attempt)
        .await
        .is_some_and(|record| record.final_state.is_none())
    {
        federation.set_status(FederationStatus::Recovering);
        start_settle(sdk.clone(), federation.clone(), client, attempt);
        return Some(attempt);
    }
    drop(client);
    federation.set_status(FederationStatus::Running);
    Some(attempt)
}

/// One task per recovering federation: blocks until the client's rescan ends, then records
/// the outcome and, on success, swaps in a usable client. While it waits, it also forwards the
/// client's own per-module progress into [`FederationInner::publish_recovery_progress`].
pub(crate) fn watch(
    sdk: Arc<SdkInner>,
    federation: Arc<FederationInner>,
    client: ClientHandleArc,
    attempt: UpstreamOperationId,
) {
    // The instance is held weakly, and its going away ends the wait: an application that lets
    // go of every handle without shutting down must get its storage back, and this task holds
    // the client, and with it the store, for as long as it waits.
    let mut instance = sdk.shutdown_watch();
    let sdk = Arc::downgrade(&sdk);
    fedimint_core::task::spawn("sdk-recovery-watch", async move {
        // A watcher starting is the one place progress is reset: whatever an earlier attempt on
        // this federation last published no longer describes anything running.
        federation.reset_recovery_progress();

        // The wait ends either with the rescan's outcome or with the federation closing,
        // whichever comes first. The second matters because the client's own status channel
        // need not close when the federation does (a coordinator whose module gave up parks
        // for ever), and a close has to get this task's clone of the client back promptly:
        // `shutdown_client` needs the last reference.
        let mut closed = federation.closed();
        let outcome = {
            let mut wait = std::pin::pin!(client.wait_for_all_recoveries());
            let mut close = std::pin::pin!(closed.wait_for(|closed| *closed));
            // Resolves on shutdown, and with an error once the instance is dropped.
            let mut gone = std::pin::pin!(instance.wait_for(|shut| *shut));
            let mut modules: BTreeMap<ModuleInstanceId, UpstreamRecoveryProgress> = BTreeMap::new();
            let mut progress = std::pin::pin!(client.subscribe_to_recovery_progress());
            let mut progress_ended = false;
            loop {
                tokio::select! {
                    outcome = &mut wait => break outcome,
                    _ = &mut close => break Err(RecoveryError::ClientStopped),
                    _ = &mut gone => break Err(RecoveryError::ClientStopped),
                    next = progress.next(), if !progress_ended => {
                        // The stream ends only when the client's status channel closes, which
                        // ends `wait` too. It is not polled again, since an ended stream
                        // answers at once and this loop would spin on it until `wait` is picked.
                        let Some((module, module_progress)) = next else {
                            progress_ended = true;
                            continue;
                        };
                        modules.insert(module, module_progress);
                        // Each change arrives as one item per recovering module, all ready at
                        // once. They are taken together, so no snapshot is published half read.
                        loop {
                            match progress.next().now_or_never() {
                                Some(Some((module, module_progress))) => {
                                    modules.insert(module, module_progress);
                                }
                                Some(None) => {
                                    progress_ended = true;
                                    break;
                                }
                                None => break,
                            }
                        }
                        match aggregate_progress(modules.values().copied()) {
                            Some(aggregate) => {
                                federation.publish_recovery_progress(attempt, aggregate);
                            }
                            None => federation.reset_recovery_progress(),
                        }
                    }
                }
            }
        };
        drop(client);
        match outcome {
            // An instance gone by now completes nothing: the next open finds the rescan over and
            // settles the attempt itself.
            Ok(()) => match sdk.upgrade() {
                Some(sdk) => complete(&sdk, &federation, attempt).await,
                None => stop_orphaned(&federation).await,
            },
            Err(RecoveryError::Failed {
                module_instance_id,
                source,
            }) => {
                record_attempt_failed(
                    &federation,
                    attempt,
                    format!("module {module_instance_id}: {}", source.fmt_compact()),
                )
                .await;
            }
            Err(RecoveryError::ClientStopped) => {
                if sdk.strong_count() == 0 {
                    stop_orphaned(&federation).await;
                }
            }
            // `RecoveryError` is `#[non_exhaustive]`: a variant this build does not recognise
            // yet is still recorded as a failure, using its whole error chain for the reason,
            // rather than leaving the attempt `Running` forever.
            Err(err) => {
                record_attempt_failed(&federation, attempt, err.fmt_compact().to_string()).await;
            }
        }
    });
}

/// Stops a federation whose instance was dropped without being shut down, the way shutting down
/// would have.
///
/// A recovery cannot be concluded without its instance, since concluding one opens a fresh
/// client, so the watcher and the settle wait end when the instance goes. An application can
/// still hold a handle to the federation or to the attempt, though, and a subscriber there waits
/// for the attempt's ending or for the federation to stop. This makes it the second, so that
/// subscriber reports `FederationClosed` instead of waiting for ever. The next open resumes the
/// attempt.
async fn stop_orphaned(federation: &FederationInner) {
    if let Err(err) = federation.stop().await {
        tracing::warn!(
            target: "fedimint_sdk",
            federation = %federation.id,
            error = %err,
            "could not cleanly shut down the client of a recovery whose instance was dropped",
        );
    }
    federation.set_status(FederationStatus::Closed);
}

/// The watcher's completion: [`finish`] under the lifecycle mutex, unless the attempt has
/// already been concluded by the time the mutex is held.
///
/// Taken because the swap and the status that follows it are a lifecycle transition, and a
/// `close_federation` or `forget_federation` interleaved between the two would have its
/// `Closed` overwritten with `Recovering` on a federation whose client had just been taken away.
/// The mutex is taken before anything else, as every lifecycle call takes it.
///
/// The attempt is re-read once the mutex is held: a `resume_recovery` that held it while the
/// rescan ended may already have swapped the client and started settling, or even have finished
/// settling outright. Either way `finish` itself, once it holds the mutex too, recognises that
/// and does not touch a client that does not need replacing a second time.
pub(crate) async fn complete(
    sdk: &Arc<SdkInner>,
    federation: &Arc<FederationInner>,
    attempt: UpstreamOperationId,
) {
    let _lifecycle = sdk.lifecycle.lock().await;
    // `Sdk::shutdown` acquires `lifecycle` before flipping `shutdown_tx` and closing storage.
    // Holding `_lifecycle` after seeing `false` guarantees the store cannot close underneath
    // `read_attempt_record` or `finish`; checking `!federation.is_open()` also skips a federation
    // closed or erased while this waited for the mutex.
    if sdk.is_shut_down() || !federation.is_open() {
        return;
    }
    if read_attempt_record(federation, attempt)
        .await
        .is_some_and(|record| record.final_state.is_some())
    {
        return;
    }
    finish(sdk, federation, attempt).await;
}

/// Phase 1 of completing a recovery: swaps in a client whose modules the rescan unlocked, then
/// starts the wait that settles the attempt once what it found has actually landed.
///
/// The caller holds the lifecycle mutex, or is the build, which runs before any handle exists to
/// take it, so nothing can close, erase or reopen the federation while this runs. This phase does
/// not mark the attempt done: a fresh client having its modules back is not the same as the notes
/// the rescan found being spendable in it yet, and only [`conclude_settle`] writes
/// [`RecoveryState::Done`], once phase 2 has waited for that. The federation's status stays
/// [`Recovering`](FederationStatus::Recovering) throughout this phase.
///
/// A no-op when a settle is already claimed for the client installed right now: `finish` can be
/// reached twice for one rescan ending (the watcher's own [`complete`], and `resume_recovery`
/// finding nothing pending), and settling can take long enough for both to run before either
/// concludes, so the second call must not swap away a client its predecessor is already watching.
pub(crate) async fn finish(
    sdk: &Arc<SdkInner>,
    federation: &Arc<FederationInner>,
    attempt: UpstreamOperationId,
) {
    if read_attempt_record(federation, attempt)
        .await
        .is_some_and(|record| record.final_state.is_some())
    {
        return;
    }
    if federation.is_settling() {
        return;
    }
    let id = federation.id;
    // The swap is what makes the recovered wallet usable: a v1 mint recovers as
    // `RecoveryMode::Unusable` and only enters the module registry on the client's next build
    // (`fedimint-mint-client/src/lib.rs:857-859`, `fedimint-client/src/client/builder.rs:955`),
    // so every generation is swapped even though only some of them need it.
    match federation
        .replace_client(|| async { sdk.open_client(&id).await })
        .await
    {
        Ok(()) => {}
        // The federation was closed, quarantined or erased while the rescan was finishing; the
        // swap was refused, and whatever did that owns the attempt's fate now. The next open
        // settles it, through `after_open`'s own catch-up branch.
        Err(err) if err.code == crate::ErrorCode::FederationClosed => return,
        Err(err) => {
            federation.set_status(FederationStatus::Quarantined {
                diagnostic: err.into(),
            });
            sdk.announce(federation);
            return;
        }
    }
    // What the extensions started for the client just retired ended with it.
    #[cfg(feature = "extension-api")]
    federation.tell_extensions().await;
    // The mutex this function's caller holds rules out anything else touching the client
    // between the swap above and this read, so the fresh client is always found here.
    let client = match federation.client(false).await {
        Ok(guard) => guard.handle(),
        Err(err) => {
            tracing::warn!(
                target: "fedimint_sdk",
                federation = %federation.id,
                attempt = %attempt.fmt_full(),
                error = %err,
                "could not read back the client just swapped in for settling",
            );
            return;
        }
    };
    start_settle(sdk.clone(), federation.clone(), client, attempt);
}

/// Starts phase 2 of completing a recovery (see [`finish`]), which waits for `client` to have
/// nothing left running before marking the attempt done. No-op if a settle is already claimed
/// for the client installed right now; see [`FederationInner::try_start_settle`].
fn start_settle(
    sdk: Arc<SdkInner>,
    federation: Arc<FederationInner>,
    client: ClientHandleArc,
    attempt: UpstreamOperationId,
) {
    let Some(identity) = federation.try_start_settle() else {
        return;
    };
    // Held weakly, and its going away ends the wait, for the reason `watch` gives: the wait is
    // unbounded (upstream checks the client's state machines every 100 ms until none is left),
    // and it holds the client and the store under it.
    let mut instance = sdk.shutdown_watch();
    let sdk = Arc::downgrade(&sdk);
    fedimint_core::task::spawn("sdk-recovery-settle", async move {
        let client_stop = client.task_group().make_handle().make_shutdown_rx();
        let stop = async move {
            tokio::select! {
                () = client_stop => {}
                // Resolves on shutdown, and with an error once the instance is dropped.
                _ = instance.wait_for(|shut| *shut) => {}
            }
        };
        // The recovery lock keeps every other facade off this federation for as long as the
        // attempt is not `Done`, so no application operation can have started a state machine
        // on it while this waits. What the fresh client does have is the recovery's own issuance
        // of what the rescan found, and possibly the wallet module claiming on-chain deposits to
        // addresses the rescan turned up: a v1 wallet's peg-in monitor and a walletv2 output
        // scanner both start with the client. Both end in consensus time once the federation
        // answers, which the issuance needs anyway, and upstream exposes no way to wait on the
        // issuance alone (its operation ids are random and internal to the mint modules).
        let settled = crate::federation::wait_holding_client(client, stop, |client| async move {
            client.wait_for_all_active_state_machines().await;
            Ok(())
        })
        .await
        .is_ok();
        // Otherwise the client stopped, or the instance went away, before settling finished:
        // whoever stopped it owns the attempt's fate now, exactly as a swap refused by a closed
        // federation does, and the next open settles an attempt left without an ending.
        match (settled, sdk.upgrade()) {
            (true, Some(sdk)) => conclude_settle(&sdk, &federation, identity, attempt).await,
            (_, None) => stop_orphaned(&federation).await,
            (false, Some(_)) => {}
        }
        // Released only after the conclusion, so a `finish` that runs in between still finds
        // the claim and leaves the client alone, and one that runs after it finds the attempt
        // done.
        federation.finish_settle(identity);
    });
}

/// Phase 2's conclusion: marks the attempt done once what the rescan found has landed, unless
/// something else already decided the attempt's fate or moved the federation on to a different
/// client while this was waiting.
///
/// Takes the lifecycle mutex, for the same reason [`complete`] does: nothing may overwrite a
/// `close_federation` or `forget_federation` interleaved between the wait ending and this.
async fn conclude_settle(
    sdk: &Arc<SdkInner>,
    federation: &Arc<FederationInner>,
    identity: u64,
    attempt: UpstreamOperationId,
) {
    let _lifecycle = sdk.lifecycle.lock().await;
    // Check before reading storage: `Sdk::shutdown` takes `lifecycle` before flipping
    // `shutdown_tx` and closing storage, so checking here prevents parking in
    // `ClaimedStore::begin_transaction` while holding `_lifecycle`. A federation that is not open
    // or is open on a client this settle was not watching is likewise no longer ours to conclude.
    if sdk.is_shut_down() || !federation.is_open() || !federation.is_current_client(identity) {
        return;
    }
    let Some(record) = read_attempt_record(federation, attempt).await else {
        return;
    };
    if record.final_state.is_some() {
        return;
    }
    // The lock is released only once `Done` is durable. Releasing it over a record that still
    // reads unfinished would leave `recovery_status` reporting a lock that is not held, and the
    // attempt's subscribers waiting for a `Done` that is never written. The write already retries
    // on conflicts, so a failure here is the store failing: the federation stays `Recovering`,
    // and `resume_recovery` or the next open settles the attempt again.
    if let Err(err) = write_final_state(federation, attempt, record, RecoveryState::Done).await {
        tracing::warn!(
            target: "fedimint_sdk",
            federation = %federation.id,
            attempt = %attempt.fmt_full(),
            error = %err,
            "could not record a finished recovery attempt as done; keeping the federation locked",
        );
        return;
    }
    federation.bump_recovery();
    federation.set_status(FederationStatus::Running);
    sdk.announce(federation);
}

/// Mints a brand new attempt: the root record naming it, then its operation record, in that
/// order, so a crash between the two reads back as `PreOpen::RecordMissing` next time rather
/// than as an attempt the root record does not name.
pub(crate) async fn new_attempt(
    sdk: &SdkInner,
    federation: &FederationInner,
) -> Result<UpstreamOperationId> {
    let attempt = UpstreamOperationId::new_random();
    crate::db::write_recovery(&sdk.db, &federation.id, &RecoveryRecord { attempt }).await?;
    federation.record_recovery_attempt(attempt).await?;
    Ok(attempt)
}

/// Replaces an attempt whose `final_state` this build cannot decode once the client has opened
/// and confirmed recovery still needs tracking, because `record_final_state` never overwrites an
/// existing `final_state`.
async fn mint_if_unknown(
    sdk: &SdkInner,
    federation: &FederationInner,
    attempt: UpstreamOperationId,
) -> UpstreamOperationId {
    let undecodable = read_attempt_record(federation, attempt)
        .await
        .and_then(|record| record.final_state)
        .is_some_and(|encoded| wire::decode_state(&encoded).is_err());
    if !undecodable {
        return attempt;
    }
    match new_attempt(sdk, federation).await {
        Ok(fresh) => fresh,
        Err(err) => {
            tracing::warn!(
                target: "fedimint_sdk",
                federation = %federation.id,
                attempt = %attempt.fmt_full(),
                error = %err,
                "could not replace an unreadable recovery attempt after opening",
            );
            attempt
        }
    }
}

/// Records that an attempt stopped, for the reason the watcher observed. Status is untouched:
/// the federation stays `Recovering`, and a later open or `resume_recovery` decides what to do
/// about the attempt from here.
async fn record_attempt_failed(
    federation: &Arc<FederationInner>,
    attempt: UpstreamOperationId,
    reason: String,
) {
    let outcome = federation
        .until_shut_down(async {
            federation.ensure_open()?;
            let Some(record) = read_attempt_record(federation, attempt).await else {
                return Ok(());
            };
            write_final_state(
                federation,
                attempt,
                record,
                RecoveryState::Failed { reason },
            )
            .await?;
            federation.bump_recovery();
            Ok(())
        })
        .await;
    match outcome {
        Ok(()) => {}
        Err(err) if err.code == crate::ErrorCode::FederationClosed => {}
        Err(err) => tracing::warn!(
            target: "fedimint_sdk",
            federation = %federation.id,
            attempt = %attempt.fmt_full(),
            error = %err,
            "could not record a failed recovery attempt",
        ),
    }
}

/// The attempt's own operation record, straight from the federation's namespace.
async fn read_attempt_record(
    federation: &FederationInner,
    attempt: UpstreamOperationId,
) -> Option<OperationRecord> {
    let db = federation.db();
    let mut dbtx = db.begin_transaction_nc().await;
    dbtx.get_value(&OperationRecordKey(attempt)).await
}

/// Encodes `state` and records it as the attempt's final state, through an [`OperationInner`]
/// built from `record`.
async fn write_final_state(
    federation: &Arc<FederationInner>,
    attempt: UpstreamOperationId,
    record: OperationRecord,
    state: RecoveryState,
) -> Result<()> {
    let encoded = wire::encode_state(&state)?;
    OperationInner {
        federation: federation.clone(),
        id: attempt,
        record,
    }
    .record_final_state(encoded)
    .await
}

/// The rescan's aggregate progress: `complete` and `total` summed, saturating, across every
/// recovering module, or `None` while any of them has not reported how much work it has.
///
/// Every recovering module is listed from the start, those that have not reported yet with an
/// empty progress, so waiting for all of them is what keeps `total` from growing, and the ratio
/// from dipping, when a module reports late. Each module counts its own units of work, history
/// items or sessions depending on what the federation supports, so the sum weighs modules by how
/// much work each has. It is a measure of how far the rescan has got, not a count of anything.
fn aggregate_progress(
    per_module: impl IntoIterator<Item = UpstreamRecoveryProgress>,
) -> Option<RecoveryProgress> {
    let mut aggregate: Option<RecoveryProgress> = None;
    for module in per_module {
        if module.is_none() {
            return None;
        }
        let so_far = aggregate.unwrap_or(RecoveryProgress {
            complete: 0,
            total: 0,
        });
        aggregate = Some(RecoveryProgress {
            complete: so_far.complete.saturating_add(module.complete),
            total: so_far.total.saturating_add(module.total),
        });
    }
    aggregate
}

#[cfg(test)]
mod tests;
