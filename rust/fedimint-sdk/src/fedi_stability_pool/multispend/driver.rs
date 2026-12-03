//! How the three multispend operation kinds are observed, and how their details are persisted.
//!
//! One driver for all three: the stability pool module owns each kind's stream of states, and
//! everything else, from the persisted final state to the details record, has the same shape for
//! every kind.

use std::any::Any;
use std::marker::PhantomData;

use fedimint_client::Client;
use fedimint_core::core::OperationId as UpstreamOperationId;
use fedimint_core::db::{Database, IDatabaseTransactionOpsCoreTyped};
use fedimint_core::util::{BoxFuture, BoxStream};
use futures::StreamExt as _;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use stability_pool_client::{
    StabilityPoolDepositOperationState, StabilityPoolTransferOperationState,
    StabilityPoolWithdrawalOperationState,
};

use super::{
    MODULE_KIND, MultispendDepositDetails, MultispendDepositState, MultispendSweepDetails,
    MultispendSweepState, MultispendTransferDetails, MultispendTransferState, chain, internal,
    module,
};
use crate::db::OperationRecord;
use crate::federation::FederationInner;
use crate::operation::{Driver, OperationState, first_state, settled, until_final};
use crate::{Amount, Error, ErrorCode, Result, Timestamp};

/// Observes [`MultispendDepositState`].
pub(crate) type MultispendDepositDriver = MultispendDriver<MultispendDepositState>;
/// Observes [`MultispendTransferState`].
pub(crate) type MultispendTransferDriver = MultispendDriver<MultispendTransferState>;
/// Observes [`MultispendSweepState`].
pub(crate) type MultispendSweepDriver = MultispendDriver<MultispendSweepState>;

/// The driver for one multispend kind, `S` being its state.
pub(crate) struct MultispendDriver<S> {
    // `fn() -> S` rather than `S`: the driver holds no state, and its `Send`/`Sync` must not
    // depend on the state type's.
    kind: PhantomData<fn() -> S>,
}

impl<S> Default for MultispendDriver<S> {
    fn default() -> Self {
        MultispendDriver { kind: PhantomData }
    }
}

/// What differs between the three kinds.
pub(crate) trait MultispendKind: OperationState + PartialEq {
    /// The details record, as the public type.
    type Details: Send + Sync + 'static;
    /// The details record, as it is persisted.
    type Wire: Serialize + DeserializeOwned + TryInto<Self::Details, Error = Error>;

    /// The module's stream of this kind's states: the current one first, and then every change,
    /// ending after the first final one. It holds no clone of `client`.
    fn updates(
        client: &Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Self>>>>;

    /// The state as it is persisted once final.
    fn encode(&self) -> String;

    /// The state back from [`encode`](MultispendKind::encode), if it is one.
    fn parse(encoded: &str) -> Option<Self>;

    /// Whether this state completes the details record, which
    /// [`completed_details`](MultispendKind::completed_details) then does.
    fn completes_details(&self) -> bool {
        false
    }

    /// The details record `details`, as it is persisted, completed with what this state knows.
    fn completed_details(&self, details: &str) -> Result<String> {
        Ok(details.to_owned())
    }
}

impl<S> Driver<S> for MultispendDriver<S>
where
    S: MultispendKind,
{
    fn current<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: UpstreamOperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<S>> {
        Box::pin(async move {
            if let Some(state) = record.final_state.as_deref().and_then(S::parse) {
                return Ok(state);
            }
            first_state(self.subscribe(federation, id, record).await?).await
        })
    }

    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: UpstreamOperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<S>>>> {
        Box::pin(async move {
            if let Some(state) = record.final_state.as_deref().and_then(S::parse) {
                return Ok(Box::pin(futures::stream::iter(vec![Ok(state)]))
                    as BoxStream<'static, Result<S>>);
            }
            // An operation made by a build whose multispend ran on another module, as a build with
            // the extension API could have, means nothing to the stability pool.
            if record.module != MODULE_KIND {
                return Err(Error::new(
                    ErrorCode::NotSupported,
                    format!(
                        "this operation was made with the {} module, and this build's multispend \
                         runs on {}",
                        record.module, MODULE_KIND
                    ),
                ));
            }
            let client = federation.client(false).await?;
            // The module's stream holds no client, so the guard goes with this call.
            let stream = S::updates(&client, id).await?;
            // The one place this build gets a live state from the module, `current` included,
            // so every state it persists as final has completed the details first. Keep it so.
            Ok(settled(until_final(completing_details(
                stream,
                federation.db(),
                id,
            ))))
        })
    }

    fn same_state(&self, previous: &S, next: &S) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &S) -> Result<String> {
        Ok(state.encode())
    }

    fn decode_state(&self, encoded: &str) -> Result<S> {
        S::parse(encoded).ok_or_else(|| {
            Error::new(
                ErrorCode::Internal,
                format!("unrecognised multispend operation state: {encoded}"),
            )
        })
    }

    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        let wire: S::Wire = serde_json::from_str(json).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("could not decode multispend operation details: {err}"),
            )
        })?;
        let details: S::Details = wire.try_into()?;
        Ok(Box::new(details))
    }
}

/// `stream`, completing the details record of the operation `id` with each state that completes
/// it before handing that state on.
///
/// So a record never reads as ended without what its ending knows: the final state is persisted
/// only after it is handed on, and completing the details again is a no-op.
fn completing_details<S>(
    stream: BoxStream<'static, Result<S>>,
    db: Database,
    id: UpstreamOperationId,
) -> BoxStream<'static, Result<S>>
where
    S: MultispendKind,
{
    Box::pin(futures::StreamExt::then(stream, move |item| {
        let db = db.clone();
        async move {
            let state = item?;
            if state.completes_details() {
                complete_details(&db, id, &state).await?;
            }
            Ok(state)
        }
    }))
}

/// Completes the details record of the operation `id` with what `state` knows.
async fn complete_details<S>(db: &Database, id: UpstreamOperationId, state: &S) -> Result<()>
where
    S: MultispendKind,
{
    db.autocommit(
        |dbtx, _| {
            let state = state.clone();
            Box::pin(async move {
                let key = crate::db::OperationRecordKey(id);
                // The operation log is authoritative and the record a decoration over it: no
                // record is nothing to complete.
                let Some(mut record) = dbtx.get_value(&key).await else {
                    return Ok(Ok(()));
                };
                let completed = match state.completed_details(&record.details) {
                    Ok(completed) => completed,
                    Err(err) => return Ok(Err(err)),
                };
                if record.details != completed {
                    record.details = completed;
                    dbtx.insert_entry(&key, &record).await;
                }
                Ok::<_, core::convert::Infallible>(Ok(()))
            })
        },
        Some(100),
    )
    .await
    .map_err(crate::db::storage_error)?
}

// Every state is spelled by its variant name. `Failed` is followed by its reason, verbatim: a
// prefix no other variant produces, so the reason, whatever it contains, never has to be told
// apart from the encoding around it. A sweep's `Done` is followed by the millisatoshi it moved.
const CREATED: &str = "Created";
const ACCEPTED: &str = "Accepted";
const DONE: &str = "Done";
const DONE_MOVING: &str = "Done:";
const FAILED: &str = "Failed:";

impl MultispendKind for MultispendDepositState {
    type Details = MultispendDepositDetails;
    type Wire = DepositDetailsWire;

    fn updates(
        client: &Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Self>>>> {
        Box::pin(async move {
            let updates = module(client)?
                .subscribe_deposit_operation(id)
                .await
                .map_err(|err| {
                    internal(format!(
                        "cannot follow the deposit: {}",
                        chain(err.as_ref())
                    ))
                })?;
            // `Box::pin` rather than `boxed`: a stream is not `Send` on wasm.
            Ok(
                Box::pin(updates.into_stream().map(|state| Ok(deposit_state(state))))
                    as BoxStream<'static, Result<Self>>,
            )
        })
    }

    fn encode(&self) -> String {
        match self {
            MultispendDepositState::Created => CREATED.to_owned(),
            MultispendDepositState::Accepted => ACCEPTED.to_owned(),
            MultispendDepositState::Done => DONE.to_owned(),
            MultispendDepositState::Failed { reason } => format!("{FAILED}{reason}"),
        }
    }

    fn parse(encoded: &str) -> Option<Self> {
        if let Some(reason) = encoded.strip_prefix(FAILED) {
            return Some(MultispendDepositState::Failed {
                reason: reason.to_owned(),
            });
        }
        match encoded {
            CREATED => Some(MultispendDepositState::Created),
            ACCEPTED => Some(MultispendDepositState::Accepted),
            DONE => Some(MultispendDepositState::Done),
            _ => None,
        }
    }
}

impl MultispendKind for MultispendTransferState {
    type Details = MultispendTransferDetails;
    type Wire = TransferDetailsWire;

    fn updates(
        client: &Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Self>>>> {
        Box::pin(async move {
            let updates = module(client)?
                .subscribe_transfer_operation(id)
                .await
                .map_err(|err| {
                    internal(format!("cannot follow the payout: {}", chain(err.as_ref())))
                })?;
            Ok(
                Box::pin(updates.into_stream().map(|state| Ok(transfer_state(state))))
                    as BoxStream<'static, Result<Self>>,
            )
        })
    }

    fn encode(&self) -> String {
        match self {
            MultispendTransferState::Created => CREATED.to_owned(),
            MultispendTransferState::Done => DONE.to_owned(),
            MultispendTransferState::Failed { reason } => format!("{FAILED}{reason}"),
        }
    }

    fn parse(encoded: &str) -> Option<Self> {
        if let Some(reason) = encoded.strip_prefix(FAILED) {
            return Some(MultispendTransferState::Failed {
                reason: reason.to_owned(),
            });
        }
        match encoded {
            CREATED => Some(MultispendTransferState::Created),
            DONE => Some(MultispendTransferState::Done),
            _ => None,
        }
    }
}

impl MultispendKind for MultispendSweepState {
    type Details = MultispendSweepDetails;
    type Wire = SweepDetailsWire;

    fn updates(
        client: &Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'_, Result<BoxStream<'static, Result<Self>>>> {
        Box::pin(async move {
            let updates = withdrawal_updates(client, id).await?;
            Ok(Box::pin(updates.map(|state| Ok(sweep_state(state))))
                as BoxStream<'static, Result<Self>>)
        })
    }

    fn encode(&self) -> String {
        match self {
            MultispendSweepState::Created => CREATED.to_owned(),
            MultispendSweepState::Accepted => ACCEPTED.to_owned(),
            MultispendSweepState::Done { amount } => format!("{DONE_MOVING}{}", amount.msats()),
            MultispendSweepState::Failed { reason } => format!("{FAILED}{reason}"),
        }
    }

    fn parse(encoded: &str) -> Option<Self> {
        if let Some(reason) = encoded.strip_prefix(FAILED) {
            return Some(MultispendSweepState::Failed {
                reason: reason.to_owned(),
            });
        }
        if let Some(msats) = encoded.strip_prefix(DONE_MOVING) {
            let amount = Amount::from_msats(msats.parse().ok()?);
            return Some(MultispendSweepState::Done { amount });
        }
        match encoded {
            CREATED => Some(MultispendSweepState::Created),
            ACCEPTED => Some(MultispendSweepState::Accepted),
            _ => None,
        }
    }

    fn completes_details(&self) -> bool {
        matches!(self, MultispendSweepState::Done { .. })
    }

    fn completed_details(&self, details: &str) -> Result<String> {
        let MultispendSweepState::Done { amount } = self else {
            return Ok(details.to_owned());
        };
        let mut wire: SweepDetailsWire = serde_json::from_str(details).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("could not decode multispend operation details: {err}"),
            )
        })?;
        wire.amount_msats = Some(amount.msats());
        serde_json::to_string(&wire).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("could not encode multispend operation details: {err}"),
            )
        })
    }
}

/// The states of the sweep `id`: a withdrawal that unlocks first, or one of idle balance only.
async fn withdrawal_updates(
    client: &Client,
    id: UpstreamOperationId,
) -> Result<BoxStream<'static, StabilityPoolWithdrawalOperationState>> {
    let module = module(client)?;
    let updates = match module.subscribe_withdraw(id).await {
        Ok(updates) => updates,
        Err(_) => module
            .subscribe_withdraw_idle_balance(id)
            .await
            .map_err(|err| internal(format!("cannot follow the sweep: {}", chain(err.as_ref()))))?,
    };
    Ok(updates.into_stream())
}

/// Waits for the sweep `id` to end, however it ends, or the refusal that says why that cannot be
/// known.
pub(super) async fn sweep_finished(client: &Client, id: UpstreamOperationId) -> Result<()> {
    let mut updates = withdrawal_updates(client, id).await?;
    while let Some(state) = updates.next().await {
        if matches!(
            sweep_state(state),
            MultispendSweepState::Done { .. } | MultispendSweepState::Failed { .. }
        ) {
            return Ok(());
        }
    }
    Err(internal(
        "the previous sweep on this federation stopped reporting before it ended",
    ))
}

fn deposit_state(state: StabilityPoolDepositOperationState) -> MultispendDepositState {
    match state {
        StabilityPoolDepositOperationState::Initiated => MultispendDepositState::Created,
        StabilityPoolDepositOperationState::TxAccepted => MultispendDepositState::Accepted,
        StabilityPoolDepositOperationState::Success => MultispendDepositState::Done,
        StabilityPoolDepositOperationState::TxRejected(reason)
        | StabilityPoolDepositOperationState::PrimaryOutputError(reason) => {
            MultispendDepositState::Failed { reason }
        }
    }
}

fn transfer_state(state: StabilityPoolTransferOperationState) -> MultispendTransferState {
    match state {
        StabilityPoolTransferOperationState::Initiated => MultispendTransferState::Created,
        StabilityPoolTransferOperationState::Success => MultispendTransferState::Done,
        StabilityPoolTransferOperationState::TxRejected(reason) => {
            MultispendTransferState::Failed { reason }
        }
    }
}

fn sweep_state(state: StabilityPoolWithdrawalOperationState) -> MultispendSweepState {
    match state {
        StabilityPoolWithdrawalOperationState::Initiated
        | StabilityPoolWithdrawalOperationState::UnlockTxAccepted
        | StabilityPoolWithdrawalOperationState::WithdrawalInitiated(_) => {
            MultispendSweepState::Created
        }
        StabilityPoolWithdrawalOperationState::WithdrawalTxAccepted(_) => {
            MultispendSweepState::Accepted
        }
        StabilityPoolWithdrawalOperationState::Success(amount) => MultispendSweepState::Done {
            amount: Amount::from_msats(amount.msats),
        },
        StabilityPoolWithdrawalOperationState::UnlockTxRejected(reason)
        | StabilityPoolWithdrawalOperationState::UnlockProcessingError(reason)
        | StabilityPoolWithdrawalOperationState::WithdrawalTxRejected(reason)
        | StabilityPoolWithdrawalOperationState::PrimaryOutputError(reason) => {
            MultispendSweepState::Failed { reason }
        }
    }
}

/// [`MultispendDepositDetails`] as it is persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DepositDetailsWire {
    account_id: String,
    amount_msats: u64,
    created_at_epoch_ms: u64,
}

impl From<&MultispendDepositDetails> for DepositDetailsWire {
    fn from(details: &MultispendDepositDetails) -> Self {
        DepositDetailsWire {
            account_id: details.account_id.to_string(),
            amount_msats: details.amount.msats(),
            created_at_epoch_ms: details.created_at.epoch_millis(),
        }
    }
}

impl TryFrom<DepositDetailsWire> for MultispendDepositDetails {
    type Error = Error;

    fn try_from(wire: DepositDetailsWire) -> Result<Self> {
        Ok(MultispendDepositDetails {
            account_id: wire.account_id.parse()?,
            amount: Amount::from_msats(wire.amount_msats),
            created_at: Timestamp::from_epoch_millis(wire.created_at_epoch_ms),
        })
    }
}

/// [`MultispendTransferDetails`] as it is persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TransferDetailsWire {
    account_id: String,
    amount_msats: u64,
    created_at_epoch_ms: u64,
}

impl From<&MultispendTransferDetails> for TransferDetailsWire {
    fn from(details: &MultispendTransferDetails) -> Self {
        TransferDetailsWire {
            account_id: details.account_id.to_string(),
            amount_msats: details.amount.msats(),
            created_at_epoch_ms: details.created_at.epoch_millis(),
        }
    }
}

impl TryFrom<TransferDetailsWire> for MultispendTransferDetails {
    type Error = Error;

    fn try_from(wire: TransferDetailsWire) -> Result<Self> {
        Ok(MultispendTransferDetails {
            account_id: wire.account_id.parse()?,
            amount: Amount::from_msats(wire.amount_msats),
            created_at: Timestamp::from_epoch_millis(wire.created_at_epoch_ms),
        })
    }
}

/// [`MultispendSweepDetails`] as it is persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SweepDetailsWire {
    /// Set once the sweep is done.
    amount_msats: Option<u64>,
    created_at_epoch_ms: u64,
}

impl From<&MultispendSweepDetails> for SweepDetailsWire {
    fn from(details: &MultispendSweepDetails) -> Self {
        SweepDetailsWire {
            amount_msats: details.amount.map(Amount::msats),
            created_at_epoch_ms: details.created_at.epoch_millis(),
        }
    }
}

impl TryFrom<SweepDetailsWire> for MultispendSweepDetails {
    type Error = Error;

    fn try_from(wire: SweepDetailsWire) -> Result<Self> {
        Ok(MultispendSweepDetails {
            amount: wire.amount_msats.map(Amount::from_msats),
            created_at: Timestamp::from_epoch_millis(wire.created_at_epoch_ms),
        })
    }
}

#[cfg(test)]
mod tests;
