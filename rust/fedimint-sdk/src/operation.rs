//! The operation model: background work observed from the outside.
//!
//! Everything the SDK does that takes longer than a single call, paying an
//! invoice, claiming a deposit, redeeming ecash, is an *operation*. An
//! operation is created by a facade call, or for an on-chain deposit by the
//! wallet finding the payment, runs in the background from that moment, is
//! persisted as it goes, and reports its progress as a sequence of states.
//! This module defines the vocabulary
//! shared by all of them: the [`OperationState`] trait each state enum
//! implements, the [`Operation`] handle used to observe one, the
//! [`OperationUpdates`] subscriber that streams its transitions, the
//! type-erased [`AnyOperation`] returned when an operation is looked up by
//! id after a restart, and the [`OperationSupport`] answer that says how far
//! this build can go with such a record.
//!
//! It also defines the half of an operation that is not a state: the
//! persisted [`OperationDetails`] record each kind keeps, the notes handed
//! out, the invoice issued, the address allocated, the fee and route of the
//! quote that was executed, read back through [`Operation::details`]. States
//! say where an operation has got to; details say what it is. Both are needed
//! to make good on the promise that an operation id is all it takes to pick
//! an operation back up, because a subscription yields the current state and
//! never replays the ones before it.

use core::time::Duration;
use std::any::Any;
use std::fmt;
use std::sync::Arc;

use fedimint_core::core::OperationId as UpstreamOperationId;
use fedimint_core::task::{MaybeSend, MaybeSync};
use fedimint_core::util::{BoxFuture, BoxStream};
use futures::StreamExt as _;

use crate::db::OperationRecord;
use crate::federation::FederationInner;
use crate::{
    EcashReceiveState, EcashSendState, Error, ErrorCode, LnReceiveState, LnSendState,
    OnchainReceiveState, OnchainSendState, OperationId, RecoveryState, Result,
};
#[cfg(feature = "multisig")]
use crate::{MultisigDepositState, MultisigSweepState, MultisigTransferState};

// The sealing module for `OperationState` and `OperationDetails`. `pub(crate)` so the facade
// modules can implement `Sealed` next to each state enum and details record they define, while
// staying unreachable from outside the crate.
pub(crate) mod sealed;

/// The progress of one operation, expressed as a flat state enum.
///
/// Each kind of operation has its own state type, [`EcashSendState`],
/// [`LnSendState`], [`OnchainReceiveState`], and so on, and this trait is
/// what they have in common: a state can say whether it is terminal.
///
/// The set of operation kinds is defined by this SDK and cannot be extended
/// from outside it.
pub trait OperationState: sealed::Sealed + Clone + Send + Sync + 'static {
    /// Whether this state is terminal, meaning the operation has finished
    /// and will never transition again.
    ///
    /// A terminal state is not necessarily a *successful* one: a refunded
    /// lightning payment and an expired invoice are both final. This is the
    /// predicate [`Operation::await_final`] waits for and the point at
    /// which an [`OperationUpdates`] subscription closes.
    fn is_final(&self) -> bool;
}

/// The persisted, per-kind record of what an operation *is*, as opposed to
/// where it has got to.
///
/// Each kind of operation has its own record, `EcashSendDetails`,
/// `LnReceiveDetails`, `OnchainReceiveDetails`, and so on, each defined
/// beside the facade that creates that operation, and this trait is what
/// they have in common. It has no methods: a details record is plain data,
/// read field by field. Read one with [`Operation::details`].
///
/// An [`OperationId`] is all it takes to pick an operation back up, and this
/// record is half of what makes that true: the notes a sender must hand to a
/// receiver, the invoice a payee must show as a QR code, the address and
/// transaction of a deposit, and the terms an operation was executed on (a
/// lightning fee and route, for instance) all live here rather than only in
/// the value the original facade call returned, because
/// [`Operation::updates`] is not a replay and would not hand them back.
///
/// # The placement rule
///
/// Every value an operation exposes belongs in exactly one of three places:
///
/// 1. **Fixed when the operation is created, or when its quote was
///    executed: the details record, and only there.** The notes, the
///    invoice, the address, the destination, the resolved amounts, the fee
///    and route the quote committed to, the moment it started. None of it
///    ever changes.
/// 2. **Set by a transition and carried by every state from then on, final
///    states included: the state, and only there.** The preimage of a
///    successful lightning payment is the example: it exists exactly when
///    [`LnSendState::Success`](crate::LnSendState::Success) does.
/// 3. **Set by a transition but not carried by every later state: both.**
///    The state announces it; the record keeps it. What claiming an
///    on-chain deposit cost is known only at
///    [`Claimed`](crate::OnchainReceiveState::Claimed), and a lightning
///    send's fee and route appear only on success; these are exactly the
///    values an `Option` field on a record is for, absent until the fact is
///    established, then set once and never changed again.
///
/// A caller never needs to have seen an earlier state: whatever it takes to
/// render or complete a reattached operation, [`Operation::details`] and the
/// current state supply between them.
#[cfg_attr(
    feature = "multisig",
    doc = "
One value is in both although its state carries it for good: what a sweep moved, which
[`MultisigSweepState::Done`](crate::MultisigSweepState::Done) announces and
[`MultisigSweepDetails::amount`](crate::MultisigSweepDetails::amount) keeps, so that the activity
history reads it off the record like every other figure."
)]
// The client's own operation log is authoritative for an operation's existence; this record is a
// decoration over it, written immediately after the module call returns and before the creating
// call hands back a handle. A crash in the gap between the two commits leaves a log entry with no
// record, repaired by reconciliation the next time the federation is opened. See below for why
// the two cannot be committed together.
// - Fields fill in at most once and never move: set at creation, or set in the same write that
//   records the transition establishing them. `None` becomes `Some` at most once and a value
//   never changes to a different value or reverts.
// - Nothing is derived at read time from a state that may have been missed; persist a value as
//   soon as it is observed.
// - No secrets beyond what the caller already holds: bearer artifacts the caller owns are fine,
//   seed material never belongs here.
// - `Debug` is a supertrait bound (unlike on `OperationState`) because every record derives it
//   under this crate's `missing_debug_implementations` lint; types that must not appear in a log
//   (see `Notes`) redact their own `Debug` instead of relying on a container to omit them.
//
// Fedimint does not let an embedder join the transaction the module commits its own operation
// log entry in: no module's creation method takes a `dbtx`, and the `_dbtx` variants that would
// allow it hang off `ClientContext`, which only a module implementation holds
// (fedimint-client-module/src/module/mod.rs:407, :682, :882). So the record is written
// immediately after the module call returns and before the creating call hands back a handle,
// which is what the crate's durability contract actually promises (see the durability section on
// `Sdk`), and a crash in the window between the two commits is repaired by
// `FederationInner::reconcile_operations`, which rebuilds a record from the log entry the module
// did commit. See fedimint/fedimint#9117 for the upstream change that would close the window;
// the note is deleted once it lands.
pub trait OperationDetails:
    sealed::Sealed + Clone + core::fmt::Debug + Send + Sync + 'static
{
}

/// An [`OperationState`] whose kind persists an [`OperationDetails`] record.
///
/// This links the two halves of the pattern: it names, for one operation
/// kind, the record that kind persists, so [`Operation::details`] can be
/// written once for every kind that implements it. Not every kind does: a
/// recovery, for instance, has no fixed facts worth persisting, so
/// [`RecoveryState`](crate::RecoveryState) does not implement this trait.
pub trait DetailedOperationState: OperationState {
    /// The record [`Operation::details`] returns for this kind.
    type Details: OperationDetails;
}

/// A handle for observing one background operation.
///
/// An operation starts running the moment it is created, which is when the
/// facade call that creates it returns or, for an on-chain deposit, when the
/// wallet finds the payment. It keeps running whether or not anyone is
/// watching. This handle observes; it does not own. Dropping it, or an
/// [`OperationUpdates`] obtained from it, does not cancel, pause, or abort
/// anything: the only thing that ends an operation is reaching a final state.
/// This holds across restarts too: an operation is persisted as it
/// progresses, resumes when the SDK is built again over the same storage, and
/// can be picked up again with
/// [`Federation::operation`](crate::Federation::operation). Most operations
/// have nothing to cancel, because the money has already moved into a
/// protocol that will resolve one way or the other; where a cancellation
/// genuinely exists it is a named request on that specific operation, see
/// [`Operation::<EcashSendState>::request_cancel`](crate::Operation::request_cancel),
/// and its outcome arrives as a state, not as the return value of the cancel
/// call.
///
/// Reattaching after a restart needs two things:
/// [`state`](Operation::state) or [`updates`](Operation::updates) for where
/// the operation has got to, which is not a history and does not replay
/// earlier states, and [`details`](Operation::details) for the facts fixed
/// when the operation was created that no state carries. The full path is
/// [`Federation::operation`](crate::Federation::operation) by id, the
/// matching accessor on [`AnyOperation`] for a typed handle, then those two
/// calls, nothing else.
///
/// A payment that fails, an invoice that expires, a deposit the federation
/// rejects: all of those are ordinary final states, reported as `Ok`. An
/// `Err` from any method here means something else went wrong, storage could
/// not be read, the federation could not be reached, the handle belongs to a
/// closed federation.
///
/// The handle is a cheap clone over shared state, like the other handles in
/// this crate.
pub struct Operation<S: OperationState> {
    inner: Arc<OperationInner>,
    driver: Arc<dyn Driver<S>>,
}

impl<S: OperationState> Clone for Operation<S> {
    /// A clone observes the same operation through the same driver; both are behind an `Arc`, so
    /// this costs two refcount bumps.
    fn clone(&self) -> Operation<S> {
        Operation {
            inner: self.inner.clone(),
            driver: self.driver.clone(),
        }
    }
}

impl<S: OperationState> fmt::Debug for Operation<S> {
    /// Hand-written rather than derived: a driver is a trait object with no `Debug`, and the
    /// state type has none either ([`OperationState`] does not require one).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Operation")
            .field("id", &self.inner.id)
            .finish_non_exhaustive()
    }
}

impl<S: OperationState> Operation<S> {
    /// This operation's id, stable for its whole lifetime including across
    /// restarts.
    ///
    /// Persist it to find the operation again with
    /// [`Federation::operation`](crate::Federation::operation), or to
    /// correlate an [`ActivityItem`](crate::ActivityItem) with a live
    /// handle.
    pub fn id(&self) -> OperationId {
        OperationId::from_upstream(self.inner.id)
    }

    /// Reads the current state.
    ///
    /// This is a point-in-time snapshot: by the time the caller looks at
    /// it, the operation may have moved on. Use [`Operation::updates`] to
    /// follow it, or [`Operation::await_final`] to wait for the end.
    ///
    /// # Errors
    ///
    /// Only for infrastructure failures:
    /// [`Storage`](crate::ErrorCode::Storage) if the state cannot be read,
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed) if the
    /// federation was closed or the SDK shut down, and
    /// [`Internal`](crate::ErrorCode::Internal) for a state this build cannot
    /// decode. A failed operation is `Ok` with a failure state, never an
    /// `Err`. Never
    /// [`UnsupportedOperation`](crate::ErrorCode::UnsupportedOperation): a
    /// typed handle exists only where [`AnyOperation::support`] was
    /// [`Observable`](OperationSupport::Observable), so a record this build
    /// cannot read is refused before a handle for it exists.
    pub async fn state(&self) -> Result<S> {
        self.inner
            .federation
            .until_shut_down(self.state_now())
            .await
    }

    /// [`state`](Self::state), without the race against shutdown.
    async fn state_now(&self) -> Result<S> {
        self.inner.federation.ensure_open()?;
        let record = self.inner.reload().await?;
        let state = self
            .driver
            .current(&self.inner.federation, self.inner.id, &record)
            .await?;
        if state.is_final() {
            // "Persist a value as soon as it is observed": a history row must be able to say an
            // operation finished without decoding its state again, and this is one of the two
            // places a final state is first seen.
            self.inner
                .record_final_state(self.driver.encode_state(&state)?)
                .await?;
        }
        Ok(state)
    }

    /// Opens a new, independent subscription to this operation's states.
    ///
    /// The subscription yields the **current state first**, immediately,
    /// and then every subsequent transition. Two properties follow:
    ///
    /// - **It is not a replay of history.** The first value is where the
    ///   operation is *now*, not where it started. An application that
    ///   subscribes to an operation which has already funded and settled
    ///   sees the settled state and then a clean close; it does not
    ///   receive the intermediate states it missed. Anything that needs the
    ///   full trail must record it as it happens, or read
    ///   [activity history](crate::Federation::activity).
    /// - **Each call is its own cursor.** Two subscriptions to the same
    ///   operation both see every transition from the moment they were
    ///   created; they do not share a position and cannot steal updates
    ///   from one another. A screen and a background sync task can each
    ///   subscribe without coordinating.
    ///
    /// Dropping the returned subscriber ends only that subscription.
    pub fn updates(&self) -> OperationUpdates<S> {
        OperationUpdates {
            inner: self.inner.clone(),
            driver: self.driver.clone(),
            stream: None,
            last: None,
            resubscribed: false,
            current_fallback_used: false,
            finished: false,
            handoff: None,
            closed: self.inner.federation.closed(),
        }
    }

    /// Waits until the operation reaches a final state and returns it.
    ///
    /// Equivalent to subscribing and reading until
    /// [`OperationState::is_final`] holds, which means it also returns
    /// immediately if the operation has already finished. The returned
    /// state may be a failure state; that is a normal, successful result of
    /// this call.
    ///
    /// # Errors
    ///
    /// Only for infrastructure failures, as for [`Operation::state`]. In
    /// particular a payment that fails yields `Ok(final state)`, and
    /// closing the federation while this is pending yields
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn await_final(&self) -> Result<S> {
        let mut updates = self.updates();
        let mut last = None;
        while let Some(state) = updates.next().await? {
            let reached_the_end = state.is_final();
            last = Some(state);
            if reached_the_end {
                break;
            }
        }
        last.ok_or_else(|| {
            // Unreachable: `next` only answers `None` once it has handed out a final state, and
            // that hand-off is what fills `last`.
            Error::new(
                ErrorCode::Internal,
                "this operation's subscription closed without a final state",
            )
        })
    }

    /// Builds a typed handle over a loaded record and the driver for its kind.
    pub(crate) fn attach(inner: Arc<OperationInner>, driver: Arc<dyn Driver<S>>) -> Operation<S> {
        Operation { inner, driver }
    }

    /// The shared state behind this handle.
    ///
    /// For the facades: a method that lives on a concrete monomorphisation of [`Operation`]
    /// (there is one, [`request_cancel`](Operation::<crate::EcashSendState>::request_cancel)) is
    /// written in its own module and cannot reach a private field of this one.
    pub(crate) fn inner(&self) -> &Arc<OperationInner> {
        &self.inner
    }
}

impl<S: DetailedOperationState> Operation<S> {
    /// Reads this operation's persisted details: the one-shot artifacts it
    /// produced and the terms it was executed on.
    ///
    /// This is the other half of observing an operation, beside
    /// [`state`](Operation::state). The state says where the operation has
    /// got to; this says what it is, the notes to hand over, the invoice to
    /// show, the address to display, the amounts, the fee and route that were
    /// committed to. See [`OperationDetails`]'s placement rule for which
    /// values appear here rather than on a state.
    ///
    /// Calling this twice returns the same values, with one exception: a
    /// field documented as filling in later goes from `None` to `Some` at
    /// most once and then never changes, and stays `None` if the fact it
    /// records never comes to exist. There is no ordering a caller has to get
    /// right between this call and [`state`](Operation::state).
    ///
    /// # Errors
    ///
    /// Only infrastructure failures,
    /// [`Storage`](crate::ErrorCode::Storage) if the record cannot be read,
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed) if the
    /// federation was closed or the SDK shut down, and
    /// [`Internal`](crate::ErrorCode::Internal). Never
    /// [`UnsupportedOperation`](crate::ErrorCode::UnsupportedOperation): a
    /// typed handle exists only for an operation this build can observe, and
    /// that is checked once, earlier, by [`AnyOperation::supported_kind`].
    pub async fn details(&self) -> Result<S::Details> {
        self.inner
            .federation
            .until_shut_down(self.details_now())
            .await
    }

    /// [`details`](Self::details), without the race against shutdown.
    async fn details_now(&self) -> Result<S::Details> {
        self.inner.federation.ensure_open()?;
        let record = self.inner.reload().await?;
        let decoded = self.driver.decode_details(&record.details)?;
        match decoded.downcast::<S::Details>() {
            Ok(details) => Ok(*details),
            // Unreachable through the public API: a typed handle is only ever built with the
            // driver its own kind registered. It is an `Internal` rather than a panic because
            // the binding layer is built with `panic = "abort"`.
            Err(_) => Err(Error::new(
                ErrorCode::Internal,
                "this operation's details record does not match its kind",
            )),
        }
    }
}

/// One independent subscription to an operation's states.
///
/// Obtained from [`Operation::updates`]. Deliberately not `Clone`: a
/// subscriber is a single cursor, so call [`Operation::updates`] again for a
/// second, independent subscription instead of copying one.
///
/// Dropping a pending [`next`](OperationUpdates::next) future cancels only
/// that wait; the subscriber survives and a later `next()` resumes from the
/// same position with no transition lost. Dropping the subscriber itself ends
/// that subscription and nothing else: other subscribers keep their own
/// cursors, and the operation keeps running either way.
pub struct OperationUpdates<S: OperationState> {
    inner: Arc<OperationInner>,
    driver: Arc<dyn Driver<S>>,
    /// The stream this subscriber is reading, opened lazily on the first `next`.
    stream: Option<BoxStream<'static, Result<S>>>,
    /// The last state handed to the caller: this subscriber's cursor.
    last: Option<S>,
    /// Whether the stream has already been re-established once since the last hand-off.
    resubscribed: bool,
    /// Whether the direct-read fallback below has already been tried once.
    current_fallback_used: bool,
    /// Whether a final state has been handed out, after which there is nothing left to say.
    finished: bool,
    /// A final state that has been reached but not yet durably persisted and returned.
    ///
    /// Set before the persist that follows a final state, and cleared only once that persist
    /// has actually succeeded and the state is on its way back to the caller. This is what makes
    /// that stretch cancellation-safe despite containing an `await`: dropping `next` while this
    /// is `Some` loses nothing, because the next call retries the persist from here instead of
    /// re-reading the stream, and `last`/`finished` do not move until it succeeds.
    handoff: Option<S>,
    /// Fires when the federation stops running, for any reason.
    ///
    /// Raced against the stream on every `next`, because a stream whose federation has gone will
    /// never yield again and an outstanding `next` has to resolve rather than wait for a
    /// transition that is not coming.
    closed: tokio::sync::watch::Receiver<bool>,
}

impl<S: OperationState> fmt::Debug for OperationUpdates<S> {
    /// Hand-written for the same reason [`Operation`]'s is: a boxed stream and a driver have no
    /// `Debug`, and neither does the state type.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperationUpdates")
            .field("id", &self.inner.id)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl<S: OperationState> OperationUpdates<S> {
    /// Waits for the next state.
    ///
    /// The three possible answers each mean exactly one thing:
    ///
    /// - `Ok(Some(state))`: the operation is in this state now. The very
    ///   first call returns the current state without waiting; later calls
    ///   resolve when the operation transitions.
    /// - `Ok(None)`: a final state was already yielded and the subscription
    ///   closed cleanly. This is the normal end of the stream, and further
    ///   calls keep returning `Ok(None)`.
    /// - `Err(_)`: an infrastructure failure. The subscription may not be
    ///   resumable afterwards; obtain a fresh one from
    ///   [`Operation::updates`] and, if the error was
    ///   [`FederationClosed`](crate::ErrorCode::FederationClosed), a fresh
    ///   [`Operation`] handle first.
    ///
    /// An operation that failed ends with `Ok(Some(failure state))` followed
    /// by `Ok(None)`. `Err` never carries the outcome of an operation, only
    /// the failure of observing it.
    ///
    /// This call is cancellation-safe: dropping the future it returns before
    /// it resolves cancels only that one wait. The subscriber remains usable,
    /// the cursor does not move, and no transition is lost, a state the
    /// operation reached while no future was pending is still delivered by
    /// the following `next()`. That is what makes it safe to race against a
    /// timeout, put in a `select!`, or abandon when a screen closes. Dropping
    /// the subscriber itself is the different event that ends the
    /// subscription; either way the operation itself keeps running.
    ///
    /// That holds from the very first call. A subscription registers with the
    /// operation's upstream notifier the first time its stream is polled,
    /// which is inside the first `next()` that gets that far, and the stream
    /// is the subscriber's from then on. A `next()` dropped before that point
    /// has not registered anything, so there is nothing it could have missed;
    /// one dropped after it keeps the stream, and everything the stream has
    /// buffered, for the following call.
    ///
    /// # Errors
    ///
    /// [`Storage`](crate::ErrorCode::Storage),
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed), or
    /// [`Internal`](crate::ErrorCode::Internal).
    pub async fn next(&mut self) -> Result<Option<S>> {
        let federation = self.inner.federation.clone();
        federation.until_shut_down(self.next_now()).await
    }

    /// [`next`](Self::next), without the race against shutdown.
    async fn next_now(&mut self) -> Result<Option<S>> {
        // The cursor is `self.last`, `self.resubscribed`, `self.current_fallback_used`,
        // `self.finished` and `self.handoff`, and every one of them lives on the subscriber
        // rather than inside this future. For a non-final state that is enough on its own: it is
        // taken from the stream and returned in the same poll, with no `await` in between, so
        // dropping this future either way leaves nothing half-done. The direct-read fallback
        // below is the same shape: `current_fallback_used` only flips once `current` has actually
        // returned, so dropping this future during either of its `await`s leaves the one attempt
        // available for a later call instead of spending it on one that never got an answer. A
        // final state has one `await` on the way out, the persist below, and `self.handoff` is
        // what makes that stretch safe too: it is set before the persist and only cleared once
        // the persist has actually succeeded, so `last`/`finished` never move ahead of a write
        // that might not have happened, and a dropped or failed persist is retried by the next
        // call instead of losing the state it was about to hand out.
        loop {
            if let Some(state) = self.handoff.clone() {
                // Checked before the persist too: once the instance has shut down its store is
                // closed, and a write there would never start. The state is kept for a later
                // call, and the operation reaches it again from storage when the location is
                // reopened.
                self.inner.federation.ensure_open()?;
                let encoded = self.driver.encode_state(&state)?;
                self.inner.record_final_state(encoded).await?;
                self.handoff = None;
                self.last = Some(state.clone());
                self.finished = true;
                return Ok(Some(state));
            }
            if self.finished {
                return Ok(None);
            }
            self.inner.federation.ensure_open()?;
            if self.stream.is_none() {
                // Reloaded rather than the cached `self.inner.record`: a resubscribe can follow a
                // `phase` write the first subscription's driver made after this handle was
                // created, and a driver that folds its starting point from `phase` needs that
                // write to be visible or it resumes from the wrong place.
                //
                // The establishment lives in this call, and only the stream it produces is kept
                // on the subscriber. Keeping the establishment itself across a dropped call was
                // tried and taken out again: a driver holds the client guard while it reads the
                // operation log, and an idle subscriber that kept that guard in an unpolled
                // future would hold the federation's close off for ever, since the close takes
                // the client's write lock before it can signal anything. Nothing is lost by not
                // keeping it, because a driver registers upstream only when its stream is first
                // polled, which is the obligation recorded on `Driver::subscribe`.
                let OperationUpdates {
                    inner,
                    driver,
                    closed,
                    ..
                } = self;
                let stream = until_closed(closed, async {
                    let record = inner.reload().await?;
                    driver.subscribe(&inner.federation, inner.id, &record).await
                })
                .await?;
                self.stream = Some(stream);
            }
            // The `ensure_open` above only catches a federation that had already stopped when
            // this call started. Racing every wait in this loop against the federation's
            // `closed` watch, through `until_closed`, is what catches one that stops while this
            // call is parked: after that neither the stream nor a driver call will ever resolve,
            // and the contract is that every outstanding `next` resolves promptly rather than
            // waiting for something that is not coming. The one wait left out on purpose is the
            // final-state persist at the top of the loop: it is a write to the SDK's own storage,
            // which a closing federation does not take away, and abandoning it would only turn a
            // state the caller is owed into a retry.
            let item = {
                let OperationUpdates { stream, closed, .. } = self;
                let Some(stream) = stream.as_mut() else {
                    // Unreachable: the block above just established it. An `Internal` rather
                    // than an `expect`, because the binding layer is built with
                    // `panic = "abort"`.
                    return Err(Error::new(
                        ErrorCode::Internal,
                        "this operation's subscription went missing",
                    ));
                };
                until_closed(closed, async { Ok(futures::StreamExt::next(stream).await) }).await?
            };
            match item {
                Some(Ok(state)) => {
                    // Taken from the stream and either returned or handed to `self.handoff` in
                    // this same poll, with no `await` in between, so the caller either receives
                    // the state (a non-final one, directly; a final one, once the handoff above
                    // has persisted it) or this state never left the stream at all.
                    if let Some(previous) = &self.last
                        && self.driver.same_state(previous, &state)
                    {
                        continue;
                    }
                    self.resubscribed = false;
                    if state.is_final() {
                        self.handoff = Some(state);
                        continue;
                    }
                    self.last = Some(state.clone());
                    return Ok(Some(state));
                }
                Some(Err(err)) => return Err(err),
                None => {
                    // Belt-and-braces: `self.last` and `self.finished` are only ever set
                    // together, by the handoff retry above, so a final `self.last` implies
                    // `self.finished` already returned `Ok(None)` at the top of this loop before
                    // the stream was ever polled again. Kept as a guard rather than removed,
                    // since nothing prevents a future change from setting one without the other.
                    if self.last.as_ref().is_some_and(OperationState::is_final) {
                        self.finished = true;
                        return Ok(None);
                    }
                    // This subscription has not handed out anything yet, so an empty stream here
                    // is not necessarily lag: a driver's stream is contractually supposed to
                    // yield the current state first, but a driver whose current state is already
                    // final can have nothing left to stream for an operation that settled before
                    // this subscription started. A direct read settles which one it was, once,
                    // before the lag-recovery path below has a chance to declare the subscription
                    // cut off over what may just be a driver with nothing to add to a state it
                    // already reported through `current`.
                    if self.last.is_none() && !self.current_fallback_used {
                        self.stream = None;
                        let OperationUpdates {
                            inner,
                            driver,
                            closed,
                            ..
                        } = self;
                        let state = until_closed(closed, async {
                            let record = inner.reload().await?;
                            driver.current(&inner.federation, inner.id, &record).await
                        })
                        .await?;
                        // Only set once `current` has actually returned: dropping this future
                        // during either `await` above must not burn the one fallback attempt on
                        // a call that never got an answer, so the next call is what turns it over
                        // instead.
                        self.current_fallback_used = true;
                        if state.is_final() {
                            self.handoff = Some(state);
                            continue;
                        }
                        self.last = Some(state.clone());
                        return Ok(Some(state));
                    }
                    // A stream that ended without a final state did not finish, it was cut off:
                    // the client's notifier ends a subscriber's stream when it falls more than
                    // ten thousand transitions behind, with only a log line to say so
                    // (`fedimint-client-module/src/sm/notifier.rs:146-154`, and the lag
                    // error it reacts to, in
                    // `fedimint-core/src/util/broadcaststream.rs:61-67`).
                    // Subscribing again re-reads the current state, which the dedupe above drops,
                    // and carries on. Once per hand-off, so a stream that cannot be established
                    // is reported rather than spun on.
                    if self.resubscribed {
                        return Err(Error::new(
                            ErrorCode::Internal,
                            "this operation's updates could not be followed: the subscription \
                             ended twice without reaching a final state",
                        ));
                    }
                    self.resubscribed = true;
                    self.stream = None;
                }
            }
        }
    }
}

/// Awaits `future`, unless the federation stops running first.
///
/// `closed` is the federation's `closed` watch. A federation that stops while `future` is
/// pending makes this resolve with `FederationClosed` instead, dropping `future`. A watch that
/// flips and reads back as running again (a federation reopened in the meantime) is not a stop,
/// and the wait carries on.
async fn until_closed<T>(
    closed: &mut tokio::sync::watch::Receiver<bool>,
    future: impl core::future::Future<Output = Result<T>>,
) -> Result<T> {
    let mut future = core::pin::pin!(future);
    loop {
        tokio::select! {
            result = &mut future => return result,
            _ = closed.changed() => {
                // `changed` also resolves once the sender is gone, which cannot happen while a
                // subscriber holds the federation through an `Arc`; reading that as a stop is
                // both the safe answer and what keeps this loop from spinning. The value itself
                // is read back rather than assumed, because a federation that comes back to
                // life flips the watch the other way.
                if closed.has_changed().is_err() || *closed.borrow_and_update() {
                    return Err(Error::new(
                        ErrorCode::FederationClosed,
                        "this federation stopped running",
                    ));
                }
            }
        }
    }
}

/// An operation whose kind is known only at runtime.
///
/// Returned by [`Federation::operation`](crate::Federation::operation),
/// which looks an operation up by id and therefore cannot know statically
/// what kind it is: the id may have come from persisted state, from an
/// [`ActivityItem`](crate::ActivityItem), or from another process's
/// notification. Read [`AnyOperation::kind`] to find out, then use the
/// matching accessor to recover a typed [`Operation`].
///
/// Like [`Operation`], this is an observation handle over a detached,
/// persisted operation, and it is a cheap clone.
///
/// # What "supported" means here
///
/// An operation is supported when this build can actually observe its typed
/// state, which takes two things: the persisted discriminator maps onto a
/// known [`OperationKind`] other than [`Unknown`](OperationKind::Unknown),
/// and the persisted state schema is one this build reads (a record written
/// by a newer SDK can name a kind this build knows while using a state schema
/// it has never seen).
///
/// Four calls answer four different questions about a record:
/// [`kind`](AnyOperation::kind) says what it is and never
/// fails; [`support`](AnyOperation::support) says how far this build can go
/// with it and why no further, as a plain value for logs and bug reports;
/// [`supported_kind`](AnyOperation::supported_kind) is the gate to pass
/// before acting on the operation, returning
/// [`UnsupportedOperation`](crate::ErrorCode::UnsupportedOperation) when it
/// is not supported; and [`raw_kind`](AnyOperation::raw_kind) gives the
/// persisted discriminator verbatim, for logs and bug reports.
///
/// The `as_*` accessors return `Some` only when the kind matches and
/// the operation is supported, and `None` otherwise, without distinguishing
/// a plain kind mismatch from an unsupported record of the matching kind:
/// use [`support`](AnyOperation::support) or
/// [`supported_kind`](AnyOperation::supported_kind) first when the answer
/// matters, for example before showing an error to the user. This keeps a
/// caller from being handed a typed [`Operation`] whose state later fails to
/// decode from [`Operation::state`] instead of from this gate.
///
/// This determination is made before any state is read, so it is not a
/// promise that reading the state will succeed. A record whose schema is
/// unrecorded is treated as not ruled out. The residue, a record that passed
/// both checks and still cannot be decoded, surfaces as
/// [`Internal`](crate::ErrorCode::Internal) from [`Operation::state`], not as
/// [`UnsupportedOperation`](crate::ErrorCode::UnsupportedOperation).
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct AnyOperation {
    inner: Arc<AnyOperationInner>,
}

// `id`, `kind`, `support`, `supported_kind` and `raw_kind` are exported
// as-is: every return type is already FFI-safe. The `as_*` downcasts stay
// in the unexported `impl AnyOperation` block below and are exported
// through the adapters in `ffi/operation.rs`, since each returns a generic
// `Operation<S>` a UniFFI object cannot carry.
#[cfg_attr(feature = "uniffi", uniffi::export)]
impl AnyOperation {
    /// This operation's id.
    pub fn id(&self) -> OperationId {
        OperationId::from_upstream(self.inner.operation.id)
    }

    /// What kind of operation this is.
    ///
    /// Never fails: an operation recorded by a build that understood
    /// something this one does not still has an id, still has a row, and
    /// reports [`OperationKind::Unknown`] here, see that variant. Use
    /// [`raw_kind`](AnyOperation::raw_kind) to find out what it was recorded
    /// as, and [`supported_kind`](AnyOperation::supported_kind) instead of
    /// this when the next thing you do is act on the operation rather than
    /// label it.
    ///
    /// This is the reading of the discriminator and nothing more, so it
    /// answers with a real kind even when nothing can be done with the
    /// operation: a record whose state was written at a schema this build
    /// cannot read still says it is a lightning send, reported as unsupported
    /// by [`support`](AnyOperation::support).
    pub fn kind(&self) -> OperationKind {
        self.inner.kind
    }

    /// How far this build can go with this operation, and why no further.
    ///
    /// The reason behind [`supported_kind`](AnyOperation::supported_kind), as
    /// an ordinary value instead of an error, for a log line, a bug report,
    /// or a message to a user. [`Observable`](OperationSupport::Observable)
    /// means supported: the matching `as_*` accessor will hand back a typed
    /// handle. Every other variant names the reason it will not, pair it with
    /// [`raw_kind`](AnyOperation::raw_kind) to say which record it was about.
    ///
    /// Infallible and cheap: it reads no storage, touches no network, and
    /// does not read the operation's state, so it is not a promise that
    /// reading the state will succeed.
    // "`Observable` means supported: the matching `as_*` accessor will hand back a typed handle"
    // is exact, not by discipline: `driver_for` below names a driver for every `OperationKind`
    // other than `Unknown`, its match has no wildcard so the compiler refuses a kind added there
    // without one, and `every_kind_this_build_writes_has_a_driver_and_reads_observable` confirms
    // `Some` for every kind this build actually writes. With a driver's existence pinned down
    // that way, `support_of` looking only at the kind and the schema version is exact too.
    pub fn support(&self) -> OperationSupport {
        self.inner.support
    }

    /// This operation's kind if this build can observe its typed state, and
    /// [`UnsupportedOperation`](crate::ErrorCode::UnsupportedOperation) if it
    /// cannot.
    ///
    /// The fallible twin of [`kind`](AnyOperation::kind) and the gate to pass
    /// before acting on an operation. `Ok(kind)` means the accessor for that
    /// kind will hand back a typed handle: it is never
    /// `Ok(OperationKind::Unknown)`, and never `Ok` for a record whose state
    /// was written at a schema version newer than this build reads, even when
    /// the kind itself is one this build knows.
    /// [`support`](AnyOperation::support) answers the same question and says
    /// which condition failed, without an error.
    ///
    /// # Errors
    ///
    /// [`UnsupportedOperation`](crate::ErrorCode::UnsupportedOperation), and
    /// nothing else, for an unrecognised discriminator or a state schema
    /// newer than this build reads. This reads no storage and touches no
    /// network: the record was already read to produce this handle.
    pub fn supported_kind(&self) -> Result<OperationKind> {
        supported_kind_of(self.kind(), &self.raw_kind())
    }

    /// The discriminator this operation was persisted under, verbatim.
    ///
    /// [`kind`](AnyOperation::kind) is this SDK's reading of the record; this
    /// is what the record actually says. The difference matters when the
    /// reading is [`OperationKind::Unknown`]: an application that reports the
    /// module and tag it did not recognise gives a user something to show
    /// and a maintainer something to fix. Available for every kind, not only
    /// the unknown one.
    ///
    /// For humans, never for control flow: use [`kind`](AnyOperation::kind)
    /// and [`supported_kind`](AnyOperation::supported_kind) to branch on.
    /// Infallible, like [`kind`](AnyOperation::kind): the record was read
    /// when this handle was created.
    pub fn raw_kind(&self) -> RawOperationKind {
        self.inner.raw.clone()
    }
}

impl AnyOperation {
    /// Recovers a typed handle if this is an out-of-band ecash send.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    pub fn as_ecash_send(&self) -> Option<Operation<EcashSendState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::EcashSend(driver) => self.typed(OperationKind::EcashSend, driver),
            // A tag whose driver observes another state type, which `typed`'s own kind check
            // would refuse in any case.
            _ => None,
        }
    }

    /// Recovers a typed handle if this is an ecash redemption.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    pub fn as_ecash_receive(&self) -> Option<Operation<EcashReceiveState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::EcashReceive(driver) => self.typed(OperationKind::EcashReceive, driver),
            _ => None,
        }
    }

    /// Recovers a typed handle if this is an outgoing lightning payment.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    pub fn as_ln_send(&self) -> Option<Operation<LnSendState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::LnSend(driver) => self.typed(OperationKind::LnSend, driver),
            _ => None,
        }
    }

    /// Recovers a typed handle if this is an incoming lightning payment.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    pub fn as_ln_receive(&self) -> Option<Operation<LnReceiveState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::LnReceive(driver) => self.typed(OperationKind::LnReceive, driver),
            _ => None,
        }
    }

    /// Recovers a typed handle if this is an on-chain withdrawal.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    pub fn as_onchain_send(&self) -> Option<Operation<OnchainSendState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::OnchainSend(driver) => self.typed(OperationKind::OnchainSend, driver),
            _ => None,
        }
    }

    /// Recovers a typed handle if this is an on-chain deposit.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    pub fn as_onchain_receive(&self) -> Option<Operation<OnchainReceiveState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::OnchainReceive(driver) => {
                self.typed(OperationKind::OnchainReceive, driver)
            }
            _ => None,
        }
    }

    /// Recovers a typed handle if this is a seed recovery.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    ///
    /// A process that dies mid-rescan leaves a persisted recovery running; on
    /// the next build, [`Federation::operation`](crate::Federation::operation)
    /// finds it and [`kind`](AnyOperation::kind) reports
    /// [`OperationKind::Recovery`], and this is how its progress is then
    /// observed.
    ///
    /// This path needs the operation id, so it is the one to use when the
    /// application kept it. When it did not,
    /// [`Sdk::recovery_status`](crate::Sdk::recovery_status) and
    /// [`Sdk::resume_recovery`](crate::Sdk::resume_recovery) reach the same
    /// recovery from the [`FederationId`](crate::FederationId) alone; the
    /// [recovery module](crate::Recovery) lays out all three routes.
    pub fn as_recovery(&self) -> Option<Operation<RecoveryState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::Recovery(driver) => self.typed(OperationKind::Recovery, driver),
            _ => None,
        }
    }

    /// Recovers a typed handle if this is a deposit into a multisig account.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    #[cfg(feature = "multisig")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multisig")))]
    pub fn as_multisig_deposit(&self) -> Option<Operation<MultisigDepositState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::MultisigDeposit(driver) => {
                self.typed(OperationKind::MultisigDeposit, driver)
            }
            _ => None,
        }
    }

    /// Recovers a typed handle if this is a payment out of a multisig account.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    #[cfg(feature = "multisig")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multisig")))]
    pub fn as_multisig_transfer(&self) -> Option<Operation<MultisigTransferState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::MultisigTransfer(driver) => {
                self.typed(OperationKind::MultisigTransfer, driver)
            }
            _ => None,
        }
    }

    /// Recovers a typed handle if this is a sweep of multisig payouts.
    ///
    /// `None` for any other kind, for a record this build cannot interpret,
    /// and for a record of *this* kind whose typed state this build cannot
    /// observe; see the type documentation for how to tell those apart.
    #[cfg(feature = "multisig")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multisig")))]
    pub fn as_multisig_sweep(&self) -> Option<Operation<MultisigSweepState>> {
        match driver_for(self.inner.kind)? {
            ErasedDriver::MultisigSweep(driver) => self.typed(OperationKind::MultisigSweep, driver),
            _ => None,
        }
    }
}

impl AnyOperation {
    /// Builds a type-erased handle over a record that has already been read.
    ///
    /// The whole support decision is made here, once, so that the four questions the type
    /// answers cost nothing afterwards.
    pub(crate) fn from_record(operation: Arc<OperationInner>) -> AnyOperation {
        let raw = RawOperationKind {
            kind: operation.record.kind.clone(),
            // An empty module is a record that names none, not a module called "".
            module: (!operation.record.module.is_empty()).then(|| operation.record.module.clone()),
            schema_version: Some(operation.record.schema_version),
        };
        let kind = kind_of_tag(&raw.kind);
        let support = support_of(kind, &raw);
        AnyOperation {
            inner: Arc::new(AnyOperationInner {
                operation,
                kind,
                raw,
                support,
            }),
        }
    }

    /// The typed handle for one kind, when this record is of that kind and this build can
    /// observe it.
    ///
    /// The caller has already found the driver, so the two conditions left are the ones about
    /// the record. Together with "this build has a driver for the kind" they are deliberately
    /// not distinguished: the accessors answer `None` for all three, and a caller who needs to
    /// know which uses [`support`](AnyOperation::support) first.
    fn typed<S>(&self, kind: OperationKind, driver: Arc<dyn Driver<S>>) -> Option<Operation<S>>
    where
        S: OperationState,
    {
        if self.inner.kind != kind {
            return None;
        }
        if !matches!(self.inner.support, OperationSupport::Observable) {
            return None;
        }
        Some(Operation::attach(self.inner.operation.clone(), driver))
    }
}

/// The discriminator an operation was persisted under, as it was written.
///
/// Returned by [`AnyOperation::raw_kind`]. This is the record's own account
/// of itself, kept readable so that a build which cannot interpret an
/// operation can still say what it could not interpret, and so that a build
/// which can is not left unable to report the schema it read.
///
/// These fields are diagnostics: log them, show them in a bug report, put
/// them behind a "details" disclosure. Do not branch on them; use
/// [`OperationKind`], [`OperationSupport`] and
/// [`AnyOperation::supported_kind`] for control flow instead.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[non_exhaustive]
pub struct RawOperationKind {
    /// The operation-kind tag as persisted, verbatim and unnormalised.
    ///
    /// For an operation this SDK wrote, the tag it wrote for it; for a
    /// record written by another build or another module set, whatever that
    /// build recorded. Always present: a record with no readable
    /// discriminator at all is not a record this crate can produce a handle
    /// for.
    pub kind: String,
    /// The federation module the record belongs to, when the record names
    /// one separately from [`kind`](RawOperationKind::kind), for example
    /// `"mint"`, `"ln"`, `"wallet"`, or a module this build has never heard
    /// of.
    ///
    /// `None` when the persisted form carries no separate module marker,
    /// which is not a failure to read one: some records simply do not have
    /// it.
    pub module: Option<String>,
    /// The schema version the record was written with, when one was
    /// recorded.
    ///
    /// `None` when the record predates versioning or does not carry a
    /// version; that is not the same as this build knowing the version is
    /// safe to read. Use [`AnyOperation::support`] for the verdict rather
    /// than comparing this value directly.
    pub schema_version: Option<u32>,
}

/// What kind of work an operation is doing.
///
/// Reported by [`AnyOperation::kind`] and carried on
/// [`ActivityItem`](crate::ActivityItem), so that a history screen can
/// label and group rows without having to resolve each one to a typed
/// handle first.
///
/// `#[non_exhaustive]`: new kinds arrive with new modules, and Rust callers
/// must include a wildcard arm. [`Unknown`](OperationKind::Unknown) is a real
/// variant every binding already has, so a kind added later is reported
/// through it rather than left undecodable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum OperationKind {
    /// Ecash spent out of band, tracked by
    /// [`EcashSendState`](crate::EcashSendState).
    EcashSend,
    /// Ecash notes redeemed into the balance, tracked by
    /// [`EcashReceiveState`](crate::EcashReceiveState).
    EcashReceive,
    /// An outgoing lightning payment, tracked by
    /// [`LnSendState`](crate::LnSendState).
    LnSend,
    /// An incoming lightning payment, tracked by
    /// [`LnReceiveState`](crate::LnReceiveState).
    LnReceive,
    /// An on-chain withdrawal, tracked by
    /// [`OnchainSendState`](crate::OnchainSendState).
    OnchainSend,
    /// An on-chain deposit, tracked by
    /// [`OnchainReceiveState`](crate::OnchainReceiveState).
    OnchainReceive,
    /// Restoring a wallet from its seed, tracked by
    /// [`RecoveryState`](crate::RecoveryState).
    Recovery,
    /// An operation this SDK version cannot interpret.
    ///
    /// Persisted operations outlive the version that created them: an
    /// application may be downgraded, or a federation may have been used
    /// with a build that supported a module this one does not. Such an
    /// operation is still real, still recorded, and still identifiable by
    /// id. What was actually persisted stays readable through
    /// [`AnyOperation::raw_kind`]: the tag, the module it belonged to, and
    /// the schema version it was written at.
    ///
    /// None of the typed accessors on [`AnyOperation`] match it; they return
    /// `None`, as they do for a mismatched kind.
    ///
    /// In [activity history](crate::ActivityItem) such a row reports
    /// [`ActivityStatus::Unknown`](crate::ActivityStatus::Unknown) rather
    /// than a guessed outcome, with
    /// [`ActivityItem::is_final`](crate::ActivityItem::is_final) still
    /// answering whether it has finished.
    Unknown,
    // A kind behind a feature is declared after every kind that is not, `Unknown` included: the
    // bindings number the kinds in this order, and the ones every build has must keep their
    // number in a build with the feature.
    /// A deposit into a multisig account, tracked by
    /// [`MultisigDepositState`](crate::MultisigDepositState).
    #[cfg(feature = "multisig")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multisig")))]
    MultisigDeposit,
    /// A payment out of a multisig account, tracked by
    /// [`MultisigTransferState`](crate::MultisigTransferState).
    #[cfg(feature = "multisig")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multisig")))]
    MultisigTransfer,
    /// Moving multisig payouts into the ecash balance, tracked by
    /// [`MultisigSweepState`](crate::MultisigSweepState).
    #[cfg(feature = "multisig")]
    #[cfg_attr(docsrs, doc(cfg(feature = "multisig")))]
    MultisigSweep,
}

/// How far this build can go with one persisted operation, decided before any
/// of its state is read.
///
/// Returned by [`AnyOperation::support`].
/// [`Observable`](OperationSupport::Observable) is the one answer that means
/// supported; every other variant names the condition that failed and means
/// there is no typed handle to be had in this build. They are different
/// things to say and to do: "written by a newer version than this one" is an
/// application that needs updating, "this build does not recognise it at
/// all" is one to put in a bug report verbatim.
/// [`AnyOperation::supported_kind`] flattens both into
/// [`UnsupportedOperation`](crate::ErrorCode::UnsupportedOperation) for
/// control flow, but a log line, a support ticket, or a message shown to a
/// user should use this type instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum OperationSupport {
    /// This build can observe the operation's typed state: the kind is one it
    /// knows, and the recorded state schema is one it reads.
    ///
    /// The matching `as_*` accessor on [`AnyOperation`] returns `Some`, and
    /// [`AnyOperation::supported_kind`] returns `Ok`. This is everything
    /// establishable before the state is read, which is not the same as a
    /// promise that reading it will succeed.
    Observable,
    /// The persisted discriminator is not one this build maps onto a kind, so
    /// there is nothing to interpret it as.
    ///
    /// [`AnyOperation::kind`] reports [`OperationKind::Unknown`] for the same
    /// record, and [`AnyOperation::raw_kind`] says what was actually written.
    UnknownKind,
    /// The kind is known, but the record's state was written at a schema
    /// version newer than this build reads.
    ///
    /// This describes a gap between the record and this build, not a defect
    /// in the record: the operation is real, the state is intact, and a
    /// build of the version that wrote it reads it fine.
    StateSchemaTooNew,
}

/// The newest operation-state schema version this build can read, for every
/// kind it knows.
///
/// One number today, because every kind's state schema is at its first
/// version and they were introduced together. It is reached through
/// `OperationKind::readable_state_schema` rather than compared directly, so
/// that a kind whose state schema is later revised on its own becomes a
/// one-line divergence there instead of a redesign here.
pub(crate) const READABLE_STATE_SCHEMA: u32 = 1;

impl OperationKind {
    /// The newest state schema version this build can read for this kind.
    ///
    /// Zero for [`Unknown`](OperationKind::Unknown): this build reads no
    /// version of an unknown kind's state. The value is never consulted for
    /// one anyway, because `support_of` refuses such a record on the first of
    /// the two conditions, before any version is compared.
    ///
    /// The match is exhaustive rather than defaulting, even though
    /// [`OperationKind`] is `#[non_exhaustive]` (which binds only outside this
    /// crate): a kind added later must state which schema this build reads
    /// for it, and a compile error is the right way to be asked.
    const fn readable_state_schema(self) -> u32 {
        match self {
            OperationKind::EcashSend
            | OperationKind::EcashReceive
            | OperationKind::LnSend
            | OperationKind::LnReceive
            | OperationKind::OnchainSend
            | OperationKind::OnchainReceive
            | OperationKind::Recovery => READABLE_STATE_SCHEMA,
            #[cfg(feature = "multisig")]
            OperationKind::MultisigDeposit
            | OperationKind::MultisigTransfer
            | OperationKind::MultisigSweep => READABLE_STATE_SCHEMA,
            OperationKind::Unknown => 0,
        }
    }
}

/// The whole support decision, as a pure function of what the record says.
///
/// Kept apart from [`AnyOperation::support`] because this is the part worth
/// testing: it takes the two values that method reads off the handle and
/// nothing else, so the whole answer is checkable without a live operation.
///
/// The order of the checks is the order of the two conditions on
/// [`AnyOperation`], and the first is a precondition of the second: an
/// unrecognised discriminator has no kind whose state schema could be
/// compared.
fn support_of(kind: OperationKind, raw: &RawOperationKind) -> OperationSupport {
    if matches!(kind, OperationKind::Unknown) {
        return OperationSupport::UnknownKind;
    }
    match raw.schema_version {
        Some(recorded) if recorded > kind.readable_state_schema() => {
            OperationSupport::StateSchemaTooNew
        }
        // Either a version this build reads, or a record that carries none,
        // which is not a failure to read one, so nothing known here rules the
        // record out. That is as far as a check made before the state is read
        // can honestly go.
        _ => OperationSupport::Observable,
    }
}

/// [`AnyOperation::supported_kind`]'s answer, as a pure function of what the
/// record says, so that the gate and the reason behind it cannot drift apart.
fn supported_kind_of(kind: OperationKind, raw: &RawOperationKind) -> Result<OperationKind> {
    // Exhaustive, with no wildcard: a reason added later must have its
    // sentence written here rather than silently reaching a caller as
    // "cannot interpret this".
    let because = match support_of(kind, raw) {
        OperationSupport::Observable => return Ok(kind),
        OperationSupport::UnknownKind => {
            "this build does not recognise that kind of operation".to_owned()
        }
        OperationSupport::StateSchemaTooNew => format!(
            "its state was written at a newer schema version than this build reads (up to {})",
            kind.readable_state_schema(),
        ),
    };
    Err(Error::new(
        ErrorCode::UnsupportedOperation,
        format!(
            "cannot act on the operation recorded as {}: {because}",
            describe_record(raw)
        ),
    ))
}

/// Renders a persisted discriminator for the one error message that carries
/// it, so that a log line says which record was refused.
///
/// For humans only, like [`RawOperationKind`] itself: the fields are quoted
/// and labelled rather than formatted for parsing.
fn describe_record(raw: &RawOperationKind) -> String {
    let mut described = format!("{:?}", raw.kind);
    if let Some(module) = &raw.module {
        described.push_str(&format!(" in module {module:?}"));
    }
    if let Some(version) = raw.schema_version {
        described.push_str(&format!(" at schema version {version}"));
    }
    described
}

/// The SDK's own operation-kind tags, the vocabulary [`OperationRecord::kind`] is written in.
///
/// SDK-owned rather than the module kind the client records, because the two do not line up in
/// either direction: one module produces several kinds (the mint produces both an out-of-band
/// send and a redemption) and one kind spans two module generations (a lightning send is `ln` on
/// one federation and `lnv2` on another). A tag is written once when an operation is created and
/// read for the life of the record, so these strings are storage format: change one and every
/// record written before the change reads back as [`OperationKind::Unknown`].
pub(crate) mod kinds;

/// This build's reading of a persisted kind tag.
///
/// A tag this build does not know is [`OperationKind::Unknown`], which is a real answer rather
/// than a failure: the operation is still recorded, still has an id, and
/// [`AnyOperation::raw_kind`] still says what it was written as.
pub(crate) fn kind_of_tag(tag: &str) -> OperationKind {
    match tag {
        kinds::ECASH_SEND => OperationKind::EcashSend,
        kinds::ECASH_RECEIVE => OperationKind::EcashReceive,
        kinds::LN_SEND => OperationKind::LnSend,
        kinds::LN_RECEIVE => OperationKind::LnReceive,
        kinds::ONCHAIN_SEND => OperationKind::OnchainSend,
        kinds::ONCHAIN_RECEIVE => OperationKind::OnchainReceive,
        kinds::RECOVERY => OperationKind::Recovery,
        #[cfg(feature = "multisig")]
        kinds::MULTISIG_DEPOSIT => OperationKind::MultisigDeposit,
        #[cfg(feature = "multisig")]
        kinds::MULTISIG_TRANSFER => OperationKind::MultisigTransfer,
        #[cfg(feature = "multisig")]
        kinds::MULTISIG_SWEEP => OperationKind::MultisigSweep,
        _ => OperationKind::Unknown,
    }
}

/// How one kind of operation is observed.
///
/// One implementation per state enum, written beside the facade that creates that kind. The
/// engine in this module owns everything the API promises about *observing* an operation, and a
/// driver owns everything specific to one kind: which client call to make, how to fold the
/// module's own state machine onto the SDK's state enum, and how the details record is spelled
/// as JSON.
///
/// Object-safe on purpose: [`driver_for`] answers with one of these per kind, and
/// `AnyOperation`'s accessors hand the matching one to a typed [`Operation`].
//
// `MaybeSend`/`MaybeSync` and `BoxFuture`/`BoxStream` rather than `Send`/`Sync` and
// `Box<dyn Future + Send>`: on `target_family = "wasm"` these expand to no bound at all
// (`fedimint-core/src/task.rs:504-536`, `fedimint-core/src/util/mod.rs:29-33`),
// which is what lets one set of types compile for both a threaded host and a browser.
//
// Every method takes the federation rather than a `&Client`, so that a driver decides for itself
// whether it needs a live client and with which `fund_touching` value, and so the engine's own
// unit tests can drive it with no client at all. The lifetimes are named rather than elided:
// with `&self` and a second reference argument, an elided output lifetime binds to `&self` and no
// implementation that touches the other argument compiles.
pub(crate) trait Driver<S>: MaybeSend + MaybeSync + 'static
where
    S: OperationState,
{
    /// The state the operation is in now, read without subscribing.
    fn current<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: UpstreamOperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<S>>;

    /// A fresh, independent stream that yields the current state first and then every
    /// transition, ending once a final state has been yielded.
    ///
    /// The stream may also end without a final state, which is not the operation finishing: the
    /// client's notifier ends a subscriber's stream when it falls behind, and the engine treats
    /// that as a signal to subscribe again.
    // One obligation on the driver itself: everything this awaits before returning must be a
    // bounded read, and the stream it returns must register with the upstream notifier when it
    // is first polled, not before. That is the shape of upstream's `subscribe_*` methods, which
    // await only the operation-log read and hand back a lazily built stream through
    // `ClientContext::outcome_or_updates` (fedimint-client-module/src/module/mod.rs:758; mint's
    // `subscribe_spend_notes` at modules/fedimint-mint-client/src/lib.rs:2705 is typical). The
    // engine keeps the returned stream across a dropped `next`, not the call that produced it,
    // and a driver that registered upstream and then parked in here, holding the client guard,
    // would in an idle subscriber hold the federation's close off for ever: `quiesce` takes the
    // client's write lock before it can signal closure.
    //
    // Two obligations on whoever writes a facade around a driver, not on the driver itself:
    // - The stream really is expected to yield the current state first. The engine's own
    //   `OperationUpdates::next` only falls back to `current` when the first stream a
    //   subscription opens ends before handing out anything at all; every other empty stream is
    //   treated as the lag this doc comment describes, not as a second chance to ask directly.
    // - `FederationInner::create_operation` has to be called while the `ClientGuard` from
    //   `FederationInner::client` is still held, with a driver whose state type `S` is the one
    //   the kind tag it is registered under in `driver_for` actually uses; the engine trusts that
    //   pairing rather than checking it; see `Operation::details`'s downcast for what happens
    //   when a kind's own facade gets it wrong.
    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: UpstreamOperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<S>>>>;

    /// Whether `next` says nothing `previous` did not already say.
    ///
    /// Every real state enum answers `previous == next`. It is a method rather than a
    /// `PartialEq` bound because [`OperationState`] deliberately does not require one, and
    /// adding a supertrait to a public trait to serve a private engine would be the wrong way
    /// round. The engine needs it because the mappings are many-to-one: two different upstream
    /// events can be the same state here, and a subscriber must not see the same state twice.
    fn same_state(&self, previous: &S, next: &S) -> bool;

    /// The state as it is persisted on [`OperationRecord::final_state`].
    ///
    /// Called only for a final state, so that a history row can report a finished operation as
    /// finished without decoding it.
    fn encode_state(&self, state: &S) -> Result<String>;

    /// The state back from what [`encode_state`](Driver::encode_state) wrote.
    ///
    /// Read by a history row to report how a finished operation turned out without asking the
    /// module again. A value this build cannot read, such as a variant a newer build added, is
    /// an error here rather than a guess; the row then reports its outcome as unknown.
    fn decode_state(&self, encoded: &str) -> Result<S>;

    /// The details record this kind persisted at creation, decoded from its JSON.
    ///
    /// Type-erased because [`Operation::details`] is one generic body over every kind: the
    /// concrete type is `S::Details`, which exists only for an `S` that implements
    /// [`DetailedOperationState`], and a trait object cannot name it. The caller downcasts
    /// straight back, so the erasure never escapes this module.
    ///
    /// A kind with no details record ([`RecoveryState`](crate::RecoveryState)) returns
    /// [`Internal`](crate::ErrorCode::Internal); no caller can reach it, because
    /// [`Operation::details`] does not exist for such a kind.
    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>>;
}

/// How long `current` waits for the next replayed state before calling the last one current.
///
/// Upstream `subscribe_*` are generators that re-run from the first state and resolve each
/// already-passed stage immediately. Draining with a short wait per item is how a point-in-time
/// answer is produced from that.
pub(crate) const CURRENT_STATE_SETTLE: Duration = Duration::from_millis(500);

/// Ends a stream after its first final state, and on the first error.
pub(crate) fn until_final<S>(
    stream: impl futures::Stream<Item = Result<S>> + MaybeSend + 'static,
) -> BoxStream<'static, Result<S>>
where
    S: OperationState,
{
    Box::pin(futures::stream::unfold(
        (Box::pin(stream), false),
        |(mut stream, done)| async move {
            if done {
                return None;
            }
            let item = stream.next().await?;
            let is_done = match &item {
                Ok(state) => state.is_final(),
                Err(_) => true,
            };
            Some((item, (stream, is_done)))
        },
    ))
}

/// A subscription that yields the current state first: the replayed history is drained until it
/// settles, the last state it produced is yielded, and every state after that is forwarded as it
/// comes.
///
/// If the inner stream ends before producing anything, this ends too, without yielding: that is
/// not an "empty" current state, it is the absence of one, and `OperationUpdates::next`'s
/// `current` fallback is what turns it into an answer. If the yielded state is final (or an
/// error), nothing more is drained for it; the underlying stream is expected to end right after,
/// per `Driver::subscribe`'s contract, so the next pull simply observes that.
pub(crate) fn settled<S>(stream: BoxStream<'static, Result<S>>) -> BoxStream<'static, Result<S>>
where
    S: OperationState,
{
    Box::pin(futures::stream::unfold(
        (stream, false),
        |(mut stream, started)| async move {
            if started {
                return stream.next().await.map(|item| (item, (stream, true)));
            }
            // The first item is awaited without a timeout: both generations yield it promptly,
            // and the engine already races every wait in this call against the federation's
            // `closed` watch. Every item after that is drained with the same per-item timeout,
            // stopping at the first final state, the first error, or the first timeout.
            let mut last = stream.next().await?;
            while matches!(&last, Ok(state) if !state.is_final()) {
                match fedimint_core::runtime::timeout(CURRENT_STATE_SETTLE, stream.next()).await {
                    Ok(Some(item)) => last = item,
                    Ok(None) | Err(_) => break,
                }
            }
            Some((last, (stream, true)))
        },
    ))
}

/// The first state a stream yields, mapping an ended stream to this operation's "no state" error.
///
/// `Driver::subscribe` already returns a stream wrapped in [`settled`], so this drains it once
/// rather than draining it a second time the way calling [`settled`] again over it would.
pub(crate) async fn first_state<S>(mut stream: BoxStream<'static, Result<S>>) -> Result<S>
where
    S: OperationState,
{
    match stream.next().await {
        Some(item) => item,
        None => Err(Error::new(
            ErrorCode::Internal,
            "this operation's subscription yielded no state",
        )),
    }
}

/// Rebuilds an SDK operation record from the client's own operation log entry.
///
/// The operation log is authoritative and the SDK's record is a decoration over it, so a crash
/// between the module's own commit and the SDK's write leaves an entry with no record. A facade
/// registers one of these for each module kind it owns and reconciliation asks each in turn.
pub(crate) trait Backfiller: MaybeSend + MaybeSync + 'static {
    /// What the SDK would have written for this entry, or `None` if this backfiller does not
    /// recognise it.
    ///
    /// `id` is the upstream operation id the entry was read under, `module_kind` is
    /// `OperationLogEntry::operation_module_kind`, `meta` is the entry's own JSON, read with
    /// `try_meta` so that a shape this build does not know is a `None` here rather than a panic,
    /// and `created_at` is the client's own creation time in milliseconds, for the details
    /// records that carry one.
    fn backfill(
        &self,
        id: UpstreamOperationId,
        module_kind: &str,
        meta: &serde_json::Value,
        created_at: u64,
    ) -> Option<Backfilled>;
}

/// What a [`Backfiller`] recovered from a log entry.
#[derive(Debug, Clone)]
pub(crate) struct Backfilled {
    /// The SDK kind tag, from [`kinds`].
    pub(crate) kind: &'static str,
    /// The details record as JSON, rebuilt from the module's own meta.
    pub(crate) details: String,
    /// The phase the entry proves was reached, if the meta says.
    pub(crate) phase: Option<u32>,
    /// The final state if known at backfill time.
    pub(crate) final_state: Option<String>,
}

/// A driver for one of the kinds, with its state type recovered by matching.
///
/// [`driver_for`] is one function over the whole kind vocabulary, so it has one return type,
/// while a [`Driver<S>`](Driver) is generic in the state enum it observes and the state
/// enums share nothing a trait object could name. This enum is the join: the caller knows which
/// variant the kind it asked about must be, and a variant that does not match is the same `None`
/// as no driver at all.
pub(crate) enum ErasedDriver {
    /// Observes [`EcashSendState`](crate::EcashSendState).
    EcashSend(Arc<dyn Driver<EcashSendState>>),
    /// Observes [`EcashReceiveState`](crate::EcashReceiveState).
    EcashReceive(Arc<dyn Driver<EcashReceiveState>>),
    /// Observes [`LnSendState`](crate::LnSendState).
    LnSend(Arc<dyn Driver<LnSendState>>),
    /// Observes [`LnReceiveState`](crate::LnReceiveState).
    LnReceive(Arc<dyn Driver<LnReceiveState>>),
    /// Observes [`OnchainSendState`](crate::OnchainSendState).
    OnchainSend(Arc<dyn Driver<OnchainSendState>>),
    /// Observes [`OnchainReceiveState`](crate::OnchainReceiveState).
    OnchainReceive(Arc<dyn Driver<OnchainReceiveState>>),
    /// Observes [`RecoveryState`](crate::RecoveryState).
    Recovery(Arc<dyn Driver<RecoveryState>>),
    /// Observes [`MultisigDepositState`](crate::MultisigDepositState).
    #[cfg(feature = "multisig")]
    MultisigDeposit(Arc<dyn Driver<MultisigDepositState>>),
    /// Observes [`MultisigTransferState`](crate::MultisigTransferState).
    #[cfg(feature = "multisig")]
    MultisigTransfer(Arc<dyn Driver<MultisigTransferState>>),
    /// Observes [`MultisigSweepState`](crate::MultisigSweepState).
    #[cfg(feature = "multisig")]
    MultisigSweep(Arc<dyn Driver<MultisigSweepState>>),
}

/// The driver this build observes `kind` with, if it has one.
///
/// A build-wide lookup rather than per-federation state, because which kinds can be observed is
/// a property of the build. A record only ever carries a tag the federation that wrote it could
/// produce, so a federation with no mint module has no `ecash_send` record to look up in the
/// first place, and a driver that does need a live client asks the federation for one itself and
/// reports honestly when there is none.
///
/// No driver is not an error anywhere: [`AnyOperation`]'s accessor for that kind answers `None`,
/// exactly as it does for a kind mismatch, and the record stays findable, listable and correctly
/// labelled.
//
// A driver holds nothing — every method takes the federation it should act on — so building one
// per lookup costs an `Arc` allocation and no state, which is what lets the arms below be plain
// expressions rather than a table of cached singletons.
pub(crate) fn driver_for(kind: OperationKind) -> Option<ErasedDriver> {
    match kind {
        // One arm per `OperationKind` variant, written by the facade that owns that kind: ecash,
        // lightning, on-chain, recovery and multisig. No wildcard: a variant added to
        // `OperationKind` does not compile until its driver is named here, which is what lets
        // `support` promise that `Observable` means a typed handle.
        OperationKind::EcashSend => Some(ErasedDriver::EcashSend(Arc::new(
            crate::ecash::EcashSendDriver,
        ))),
        OperationKind::EcashReceive => Some(ErasedDriver::EcashReceive(Arc::new(
            crate::ecash::EcashReceiveDriver,
        ))),
        OperationKind::LnSend => Some(ErasedDriver::LnSend(Arc::new(
            crate::lightning::LnSendDriver,
        ))),
        OperationKind::LnReceive => Some(ErasedDriver::LnReceive(Arc::new(
            crate::lightning::LnReceiveDriver,
        ))),
        OperationKind::OnchainSend => Some(ErasedDriver::OnchainSend(Arc::new(
            crate::onchain::OnchainSendDriver,
        ))),
        OperationKind::OnchainReceive => Some(ErasedDriver::OnchainReceive(Arc::new(
            crate::onchain::OnchainReceiveDriver,
        ))),
        OperationKind::Recovery => Some(ErasedDriver::Recovery(Arc::new(
            crate::recovery::RecoveryDriver,
        ))),
        #[cfg(feature = "multisig")]
        OperationKind::MultisigDeposit => Some(ErasedDriver::MultisigDeposit(Arc::new(
            crate::multisig::MultisigDepositDriver::default(),
        ))),
        #[cfg(feature = "multisig")]
        OperationKind::MultisigTransfer => Some(ErasedDriver::MultisigTransfer(Arc::new(
            crate::multisig::MultisigTransferDriver::default(),
        ))),
        #[cfg(feature = "multisig")]
        OperationKind::MultisigSweep => Some(ErasedDriver::MultisigSweep(Arc::new(
            crate::multisig::MultisigSweepDriver::default(),
        ))),
        // No driver, by construction: an unrecognised kind has nothing to observe.
        OperationKind::Unknown => None,
    }
}

/// The backfillers this build has, in the order reconciliation offers a log entry to them.
///
/// A list rather than a lookup keyed by kind, because a backfiller is asked about an upstream
/// *module* kind and one module produces several of the SDK's kinds: the facade that owns the
/// module is the only thing that can tell them apart.
pub(crate) fn backfillers() -> Vec<Arc<dyn Backfiller>> {
    // One entry per facade that owns a module kind: ecash, lightning, on-chain. The probe entry
    // is the engine's own fixture and exists only in a test build.
    #[cfg(test)]
    return vec![
        Arc::new(EcashBackfiller) as Arc<dyn Backfiller>,
        Arc::new(ProbeBackfiller) as Arc<dyn Backfiller>,
        Arc::new(crate::lightning::LnBackfiller),
        Arc::new(crate::onchain::OnchainBackfiller),
    ];
    #[cfg(not(test))]
    vec![
        Arc::new(EcashBackfiller) as Arc<dyn Backfiller>,
        Arc::new(crate::lightning::LnBackfiller),
        Arc::new(crate::onchain::OnchainBackfiller),
    ]
}

/// A backfiller that reconstructs ecash operations from upstream mint operation logs.
///
/// Reconstructed, not observed: this runs from the module's own persisted log entry
/// alone, with no live federation connection and no fee-consensus lookup available to
/// it (see [`Backfiller::backfill`]'s signature). When the creating facade persisted
/// terms into `extra_meta` / `custom_meta`, those terms (`requested_amount`, `fee`,
/// `net_credit`, timestamps) are restored; otherwise, unrecorded terms fall back to
/// honest placeholders (e.g. zero fee, the operation log's created_at timestamp).
///
/// # Not every mint log entry is a user's operation
///
/// A mint module logs its own internal work in the same log, in the same shapes: the v1
/// mint's change-making is a `Reissuance`, exactly like a user receive, and the send
/// driver's reclaim of an unredeemed mintv2 send is a `Receive`, exactly like a user
/// receive. Both are recognised only by the `"facade"` marker this crate writes
/// (`FACADE_ECASH_RECEIVE`), and an entry without it is left unclaimed rather than
/// guessed at — reconciliation then records it as an opaque internal operation, which
/// reports no amount and no direction, instead of inventing an activity row for money
/// that is already accounted for elsewhere.
///
/// [`Ecash::send`]: crate::ecash::Ecash::send
/// [`Ecash::receive`]: crate::ecash::Ecash::receive
pub(crate) struct EcashBackfiller;

impl Backfiller for EcashBackfiller {
    fn backfill(
        &self,
        _id: UpstreamOperationId,
        module_kind: &str,
        meta: &serde_json::Value,
        created_at: u64,
    ) -> Option<Backfilled> {
        if module_kind == "mintv2" {
            let op_meta: fedimint_mintv2_client::MintOperationMeta =
                serde_json::from_value(meta.clone()).ok()?;
            return match op_meta {
                // Mintv2 out-of-band sends have no upstream state machine or subscription to
                // observe (in mintv2, a send is an immediate bearer extraction with no lifecycle
                // polling); `EcashSendDriver` resolves the outcome itself, from this same record,
                // by attempting the reclaim once past `reclaim_at` (see `mintv2_send_state`). The
                // notes are already out of the balance by the time this entry exists at all, so a
                // crash between `mint.send` committing this log entry and the SDK's own
                // `create_operation` write must not leave them unrecoverable: `ecash` is upstream's
                // own copy of exactly what was extracted, decodable on its own.
                fedimint_mintv2_client::MintOperationMeta::Send { ecash, custom_meta } => {
                    let notes = ecash.parse::<crate::Notes>().ok()?;
                    let notes_value = notes.value();
                    let (req_amount, fee_msats, total_msats, reclaim_at, created_at_ms) =
                        if let Some(meta_obj) = custom_meta.as_object() {
                            let req = meta_obj
                                .get("requested_amount_msats")
                                .and_then(|v| v.as_u64())
                                .unwrap_or_else(|| notes_value.msats());
                            let fee = meta_obj
                                .get("fee_msats")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            let total = notes_value.msats().saturating_add(fee);
                            let reclaim = meta_obj
                                .get("reclaim_at_epoch_ms")
                                .and_then(|v| v.as_u64())
                                // No copy of the reclaim deadline: `EcashSendDriver` treats `0` as
                                // already due, so a rebuilt record is checked immediately rather
                                // than assumed still pending.
                                .unwrap_or(0);
                            let created = meta_obj
                                .get("created_at_epoch_ms")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(created_at);
                            (req, fee, total, reclaim, created)
                        } else {
                            (
                                notes_value.msats(),
                                0u64,
                                notes_value.msats(),
                                0,
                                created_at,
                            )
                        };
                    let wire = crate::ecash::EcashSendDetailsWire {
                        notes: notes.to_string(),
                        requested_amount_msats: req_amount,
                        notes_value_msats: notes_value.msats(),
                        fee_msats,
                        total_debited_msats: total_msats,
                        reclaim_at_epoch_ms: reclaim_at,
                        created_at_epoch_ms: created_at_ms,
                    };
                    let details = serde_json::to_string(&wire).ok()?;
                    Some(Backfilled {
                        kind: kinds::ECASH_SEND,
                        details,
                        phase: Some(1),
                        final_state: None,
                    })
                }
                fedimint_mintv2_client::MintOperationMeta::Receive {
                    ecash, custom_meta, ..
                } => {
                    // Only a receive this facade created is a user-facing incoming receive.
                    // The send driver submits a mintv2 receive of its own to reclaim an
                    // unredeemed send (`ecash::mintv2_send_state`), marked
                    // `FACADE_ECASH_SEND_RECLAIM`; rebuilding that as an `ECASH_RECEIVE` would
                    // put the same money in history twice — once as the send returning, and
                    // again as ecash arriving — so it is left unclaimed and reconciliation
                    // records it as the opaque internal operation it is.
                    //
                    // Gating on the marker rather than merely excluding the reclaim one is
                    // deliberate: it fails closed. The cost is that a mintv2 receive some
                    // *other* client performed against this wallet is no longer rebuilt as an
                    // activity row, which is a display gap and never a lost operation — the
                    // log entry itself is untouched, and the money it credited is in the
                    // balance either way.
                    let meta_obj = custom_meta.as_object()?;
                    if meta_obj.get("facade").and_then(|facade| facade.as_str())
                        != Some(crate::ecash::FACADE_ECASH_RECEIVE)
                    {
                        return None;
                    }

                    let decoded_ecash = fedimint_core::base32::decode_prefixed::<
                        fedimint_mintv2_client::ECash,
                    >(
                        fedimint_core::base32::FEDIMINT_PREFIX, &ecash
                    )
                    .ok();
                    let parsed_notes = ecash.parse::<crate::Notes>().ok().or_else(|| {
                        decoded_ecash
                            .as_ref()
                            .map(|e| crate::Notes::from_mintv2(e.clone()))
                    });
                    let decoded_amount = decoded_ecash
                        .as_ref()
                        .map(|e| e.amount().msats)
                        .or_else(|| parsed_notes.as_ref().map(|n| n.value().msats()));
                    let notes_val = decoded_amount
                        .or_else(|| meta_obj.get("notes_value_msats").and_then(|v| v.as_u64()))?;
                    let fee_msats = meta_obj
                        .get("fee_msats")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let net_credit = meta_obj
                        .get("net_credit_msats")
                        .and_then(|v| v.as_u64())
                        .unwrap_or_else(|| notes_val.saturating_sub(fee_msats));
                    let created_at_ms = meta_obj
                        .get("created_at_epoch_ms")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(created_at);
                    let wire = crate::ecash::EcashReceiveDetailsWire {
                        notes: parsed_notes.map(|n| n.to_string()),
                        notes_value_msats: notes_val,
                        fee_msats,
                        net_credit_msats: net_credit,
                        created_at_epoch_ms: created_at_ms,
                    };
                    let details = serde_json::to_string(&wire).ok()?;
                    Some(Backfilled {
                        kind: kinds::ECASH_RECEIVE,
                        details,
                        phase: Some(1),
                        final_state: None,
                    })
                }
                fedimint_mintv2_client::MintOperationMeta::Reissue { .. } => None,
            };
        }

        #[cfg(feature = "v1-modules")]
        if module_kind == "mint" {
            return Self::backfill_mint(meta, created_at);
        }
        None
    }
}

#[cfg(feature = "v1-modules")]
impl EcashBackfiller {
    /// [`Backfiller::backfill`] for an entry of the v1 mint.
    fn backfill_mint(meta: &serde_json::Value, created_at: u64) -> Option<Backfilled> {
        let op_meta: fedimint_mint_client::MintOperationMeta =
            serde_json::from_value(meta.clone()).ok()?;
        match op_meta.variant {
            fedimint_mint_client::MintOperationMetaVariant::SpendOOB {
                requested_amount,
                oob_notes,
                ..
            } => {
                let notes = crate::Notes::from_upstream(oob_notes);
                let notes_value = notes.value();
                let (req_amount, fee_msats, total_msats, reclaim_at, created_at_ms) =
                    if let Some(meta_obj) = op_meta.extra_meta.as_object() {
                        let req = meta_obj
                            .get("requested_amount_msats")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(requested_amount.msats);
                        let fee = meta_obj
                            .get("fee_msats")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let total = notes_value.msats().saturating_add(fee);
                        let reclaim = meta_obj
                            .get("reclaim_at_epoch_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let created = meta_obj
                            .get("created_at_epoch_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(created_at);
                        (req, fee, total, reclaim, created)
                    } else {
                        (
                            requested_amount.msats,
                            0u64,
                            notes_value.msats(),
                            0,
                            created_at,
                        )
                    };
                let wire = crate::ecash::EcashSendDetailsWire {
                    notes: notes.to_string(),
                    requested_amount_msats: req_amount,
                    notes_value_msats: notes_value.msats(),
                    fee_msats,
                    total_debited_msats: total_msats,
                    reclaim_at_epoch_ms: reclaim_at,
                    created_at_epoch_ms: created_at_ms,
                };
                let details = serde_json::to_string(&wire).ok()?;
                Some(Backfilled {
                    kind: kinds::ECASH_SEND,
                    details,
                    phase: Some(1),
                    final_state: None,
                })
            }
            fedimint_mint_client::MintOperationMetaVariant::Reissuance { .. } => {
                let is_ecash_receive = op_meta
                    .extra_meta
                    .as_object()
                    .and_then(|obj| obj.get("facade"))
                    .and_then(|v| v.as_str())
                    == Some(crate::ecash::FACADE_ECASH_RECEIVE);
                if !is_ecash_receive {
                    return None;
                }
                let notes_value_msats = op_meta.amount.msats;
                let (fee_msats, net_credit, created_at_ms) =
                    if let Some(meta_obj) = op_meta.extra_meta.as_object() {
                        let fee = meta_obj
                            .get("fee_msats")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let net = meta_obj
                            .get("net_credit_msats")
                            .and_then(|v| v.as_u64())
                            .unwrap_or_else(|| notes_value_msats.saturating_sub(fee));
                        let created = meta_obj
                            .get("created_at_epoch_ms")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(created_at);
                        (fee, net, created)
                    } else {
                        (0u64, notes_value_msats, created_at)
                    };
                let wire = crate::ecash::EcashReceiveDetailsWire {
                    notes: None,
                    notes_value_msats,
                    fee_msats,
                    net_credit_msats: net_credit,
                    created_at_epoch_ms: created_at_ms,
                };
                let details = serde_json::to_string(&wire).ok()?;
                Some(Backfilled {
                    kind: kinds::ECASH_RECEIVE,
                    details,
                    phase: Some(1),
                    final_state: None,
                })
            }
        }
    }
}

/// A driver for a real kind, so the type-erased accessors can be exercised end to end.
///
/// The engine's own behaviour is covered against `ProbeState`; this exists to check the wiring
/// from a persisted tag to a typed handle, which needs one of the public state enums.
//
// At file scope rather than inside `mod tests`, because `driver_for` above returns it and
// `federation.rs`'s tests use it too, and a `mod tests` is private to its own file.
#[cfg(test)]
pub(crate) struct ProbeEcashSendDriver;

#[cfg(test)]
impl Driver<EcashSendState> for ProbeEcashSendDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<EcashSendState>> {
        Box::pin(async { Ok(EcashSendState::Redeemed) })
    }

    fn subscribe<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<EcashSendState>>>> {
        Box::pin(async {
            Ok(
                Box::pin(futures::stream::iter(vec![Ok(EcashSendState::Redeemed)]))
                    as BoxStream<'static, _>,
            )
        })
    }

    fn same_state(&self, previous: &EcashSendState, next: &EcashSendState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &EcashSendState) -> Result<String> {
        Ok(format!("{state:?}"))
    }

    fn decode_state(&self, encoded: &str) -> Result<EcashSendState> {
        match encoded {
            "Created" => Ok(EcashSendState::Created),
            "CancelRequested" => Ok(EcashSendState::CancelRequested),
            "Canceled" => Ok(EcashSendState::Canceled),
            "Redeemed" => Ok(EcashSendState::Redeemed),
            _ => Err(Error::new(
                ErrorCode::Internal,
                format!("unrecognised ecash send state: {encoded}"),
            )),
        }
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(
            ErrorCode::Internal,
            "the ecash probe has no details",
        ))
    }
}

/// A backfiller that claims the probe module's entries, for the reconciliation tests.
///
/// The only one this build has, so the reconciliation tests distinguish a claimed entry from an
/// unclaimed one by the module kind they write the log entry under rather than by which
/// backfillers are installed.
#[cfg(test)]
pub(crate) struct ProbeBackfiller;

#[cfg(test)]
impl Backfiller for ProbeBackfiller {
    fn backfill(
        &self,
        _id: UpstreamOperationId,
        module_kind: &str,
        meta: &serde_json::Value,
        _created_at: u64,
    ) -> Option<Backfilled> {
        (module_kind == "probe_module").then(|| Backfilled {
            kind: kinds::ECASH_SEND,
            details: meta.to_string(),
            phase: Some(1),
            final_state: None,
        })
    }
}

/// The shared per-operation state a typed handle and every subscriber of it observe.
///
/// Holds the federation the operation belongs to, its id, and the record as it read when the
/// handle was made. The cached record is what the cheap, infallible accessors answer from
/// ([`AnyOperation::kind`] and [`AnyOperation::raw_kind`] promise to read no storage); anything
/// that must see a field filled in since then reloads it.
#[derive(Debug)]
pub(crate) struct OperationInner {
    /// The federation this operation belongs to, which owns the namespace it is recorded in and
    /// the drivers that observe it.
    pub(crate) federation: Arc<FederationInner>,
    /// The client's own id for the operation, which is also the key of its record.
    pub(crate) id: UpstreamOperationId,
    /// The record as it read when this handle was made.
    pub(crate) record: OperationRecord,
}

impl OperationInner {
    /// Reads this operation's record again.
    ///
    /// The cached copy is a snapshot taken when the handle was made; a field documented as
    /// filling in later has to be read from storage to be seen.
    ///
    /// # Errors
    ///
    /// [`Storage`](crate::ErrorCode::Storage) if the namespace cannot be read, and
    /// [`Internal`](crate::ErrorCode::Internal) if the record has gone, which can only happen if
    /// something outside this crate wrote to its namespace.
    pub(crate) async fn reload(&self) -> Result<OperationRecord> {
        use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

        let db = self.federation.db();
        let mut dbtx = db.begin_transaction_nc().await;
        dbtx.get_value(&crate::db::OperationRecordKey(self.id))
            .await
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::Internal,
                    format!("no record for operation {}", self.id.fmt_full()),
                )
            })
    }

    /// Records a final state on this operation's record, once.
    ///
    /// Called the first time a final state is observed, from either
    /// [`Operation::state`] or [`OperationUpdates::next`], so that an operation reads as
    /// finished without its state having to be decoded again. Writing it twice is not an error
    /// and not a second write: the first value stands, because a final state is final.
    ///
    /// # Errors
    ///
    /// [`Storage`](crate::ErrorCode::Storage).
    pub(crate) async fn record_final_state(&self, encoded: String) -> Result<()> {
        use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

        let db = self.federation.db();
        let id = self.id;
        db.autocommit(
            |dbtx, _| {
                let encoded = encoded.clone();
                Box::pin(async move {
                    let key = crate::db::OperationRecordKey(id);
                    let Some(mut record) = dbtx.get_value(&key).await else {
                        // The operation log is authoritative and this record is a decoration
                        // over it; nothing to decorate is not a failure to observe.
                        return Ok(());
                    };
                    if record.final_state.is_some() {
                        return Ok(());
                    }
                    record.final_state = Some(encoded);
                    dbtx.insert_entry(&key, &record).await;
                    Ok::<(), core::convert::Infallible>(())
                })
            },
            Some(100),
        )
        .await
        .map_err(crate::db::storage_error)
    }

    /// Records that a cancellation was asked for, once.
    ///
    /// The whole of what `Ok` means on
    /// [`request_cancel`](Operation::<crate::EcashSendState>::request_cancel): the intent is in
    /// local storage and will survive a restart or a period offline. Nothing here reaches the
    /// federation.
    ///
    /// A second request is not a second intent, and a request made after the outcome was already
    /// recorded does nothing, so both are `Ok` and neither writes.
    ///
    /// # Errors
    ///
    /// [`Storage`](crate::ErrorCode::Storage), and nothing else: an unreachable federation or a
    /// slow guardian is not a failure of recording an intent.
    pub(crate) async fn persist_cancel_request(&self) -> Result<()> {
        use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

        let db = self.federation.db();
        let id = self.id;
        // Hoisted out of the closure, which may run more than once
        // (`fedimint-core/src/db/mod.rs:542-544`).
        let requested_at = crate::db::now_millis();
        db.autocommit(
            |dbtx, _| {
                Box::pin(async move {
                    let key = crate::db::OperationRecordKey(id);
                    let Some(mut record) = dbtx.get_value(&key).await else {
                        return Ok(());
                    };
                    // Finality is read off the record rather than by asking the driver, so that
                    // this call cannot fail in any way its documented error set does not allow.
                    // An operation that has finished but whose outcome nobody has observed yet
                    // still records the intent, which is harmless: the reclaim it schedules is a
                    // no-op once the notes are gone.
                    if record.cancel_requested_at.is_some() || record.final_state.is_some() {
                        return Ok(());
                    }
                    record.cancel_requested_at = Some(requested_at);
                    dbtx.insert_entry(&key, &record).await;
                    Ok::<(), core::convert::Infallible>(())
                })
            },
            Some(100),
        )
        .await
        .map_err(crate::db::storage_error)
    }

    /// Records how far this operation has got, for the mappings that need to know after a
    /// restart.
    ///
    /// Two upstream events carry the same name for opposite outcomes depending on whether
    /// funding completed, and once the process has restarted the persisted phase is the only
    /// thing that tells them apart. It only ever moves forward, because a subscription replays
    /// the current state on every re-subscribe and must not walk it back.
    ///
    /// # Errors
    ///
    /// [`Storage`](crate::ErrorCode::Storage).
    pub(crate) async fn record_phase(&self, phase: u32) -> Result<()> {
        record_phase_in(&self.federation.db(), self.id, phase).await
    }
}

/// [`OperationInner::record_phase`] for a caller that holds a database handle rather than an
/// operation handle: a driver's stream, which outlives the borrow it was created from.
///
/// # Errors
///
/// [`Storage`](crate::ErrorCode::Storage).
pub(crate) async fn record_phase_in(
    db: &fedimint_core::db::Database,
    id: UpstreamOperationId,
    phase: u32,
) -> Result<()> {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    db.autocommit(
        |dbtx, _| {
            Box::pin(async move {
                let key = crate::db::OperationRecordKey(id);
                let Some(mut record) = dbtx.get_value(&key).await else {
                    return Ok(());
                };
                if record.phase.is_some_and(|reached| reached >= phase) {
                    return Ok(());
                }
                record.phase = Some(phase);
                dbtx.insert_entry(&key, &record).await;
                Ok::<(), core::convert::Infallible>(())
            })
        },
        Some(100),
    )
    .await
    .map_err(crate::db::storage_error)
}

/// Replaces the details JSON of one record, for a documented fill-in-later field.
///
/// The one legitimate use is a field that goes from absent to present once
/// ([`OperationDetails`]'s placement rule); the caller passes the whole record re-encoded, and
/// a record that has gone is not an error, exactly as in [`record_phase_in`].
///
/// # Errors
///
/// [`Storage`](crate::ErrorCode::Storage).
pub(crate) async fn write_details_in(
    db: &fedimint_core::db::Database,
    id: UpstreamOperationId,
    details: String,
) -> Result<()> {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    db.autocommit(
        |dbtx, _| {
            let details = details.clone();
            Box::pin(async move {
                let key = crate::db::OperationRecordKey(id);
                let Some(mut record) = dbtx.get_value(&key).await else {
                    return Ok(());
                };
                if record.details == details {
                    return Ok(());
                }
                record.details = details;
                dbtx.insert_entry(&key, &record).await;
                Ok::<(), core::convert::Infallible>(())
            })
        },
        Some(100),
    )
    .await
    .map_err(crate::db::storage_error)
}

/// The key under which the SDK's own details record rides inside a module's metadata, so a
/// record rebuilt from the module's log entry after a crash carries the exact quoted terms.
pub(crate) const CUSTOM_META_KEY: &str = "fedimint_sdk";

/// The details record wrapped for a module's custom metadata.
pub(crate) fn custom_meta<W>(wire: &W) -> Result<serde_json::Value>
where
    W: serde::Serialize,
{
    let wire = serde_json::to_value(wire).map_err(custom_meta_encode_error)?;
    Ok(serde_json::json!({ CUSTOM_META_KEY: wire }))
}

/// The details record carried inside a module's custom metadata, if this SDK put one there.
pub(crate) fn from_custom_meta<W>(meta: &serde_json::Value) -> Option<W>
where
    W: serde::de::DeserializeOwned,
{
    let wire = meta.as_object()?.get(CUSTOM_META_KEY)?;
    serde_json::from_value(wire.clone()).ok()
}

fn custom_meta_encode_error(err: serde_json::Error) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("could not encode a custom-meta record: {err}"),
    )
}

/// The shared state behind a type-erased operation handle.
///
/// The record was read to produce the handle, so every question [`AnyOperation`] answers is
/// answered from here without reading storage or touching the network, which is what lets all
/// four of them be infallible and cheap.
#[derive(Debug)]
struct AnyOperationInner {
    /// Everything a typed handle would need, ready to be handed to one.
    operation: Arc<OperationInner>,
    /// This build's reading of the record's tag.
    kind: OperationKind,
    /// What the record literally says, for logs and bug reports.
    raw: RawOperationKind,
    /// How far this build can go with the record, decided once when the handle was made.
    support: OperationSupport,
}

#[cfg(test)]
mod tests;
