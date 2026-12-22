//! How the three multisig operation kinds are observed, and how their details are persisted.
//!
//! One driver for all three: the backend owns each kind's stream of states, and everything else,
//! from the persisted final state to the details record, has the same shape for every kind.

use std::any::Any;
use std::marker::PhantomData;

use fedimint_client::Client;
use fedimint_core::core::OperationId as UpstreamOperationId;
use fedimint_core::db::{Database, IDatabaseTransactionOpsCoreTyped};
use fedimint_core::util::{BoxFuture, BoxStream};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::{
    MultisigBackend, MultisigDepositDetails, MultisigDepositState, MultisigSweepDetails,
    MultisigSweepState, MultisigTransferDetails, MultisigTransferState,
};
use crate::db::OperationRecord;
use crate::federation::FederationInner;
use crate::multisig::account::AmountWire;
use crate::operation::{Driver, OperationState, first_state, settled, until_final};
use crate::{Amount, Error, ErrorCode, MultisigAmount, Result, Timestamp};

/// Observes [`MultisigDepositState`].
pub(crate) type MultisigDepositDriver = MultisigDriver<MultisigDepositState>;
/// Observes [`MultisigTransferState`].
pub(crate) type MultisigTransferDriver = MultisigDriver<MultisigTransferState>;
/// Observes [`MultisigSweepState`].
pub(crate) type MultisigSweepDriver = MultisigDriver<MultisigSweepState>;

/// The driver for one multisig kind, `S` being its state.
pub(crate) struct MultisigDriver<S> {
    // `fn() -> S` rather than `S`: the driver holds no state, and its `Send`/`Sync` must not
    // depend on the state type's.
    kind: PhantomData<fn() -> S>,
}

impl<S> Default for MultisigDriver<S> {
    fn default() -> Self {
        MultisigDriver { kind: PhantomData }
    }
}

/// What differs between the three kinds.
pub(crate) trait MultisigKind: OperationState + PartialEq {
    /// The details record, as the public type.
    type Details: Send + Sync + 'static;
    /// The details record, as it is persisted.
    type Wire: Serialize + DeserializeOwned + TryInto<Self::Details, Error = Error>;

    /// The backend's stream of this kind's states.
    fn updates<'a>(
        backend: &'a dyn MultisigBackend,
        client: &'a Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<Self>>>>;

    /// The state as it is persisted once final.
    fn encode(&self) -> String;

    /// The state back from [`encode`](MultisigKind::encode), if it is one.
    fn parse(encoded: &str) -> Option<Self>;

    /// Whether this state completes the details record, which
    /// [`completed_details`](MultisigKind::completed_details) then does.
    fn completes_details(&self) -> bool {
        false
    }

    /// The details record `details`, as it is persisted, completed with what this state knows.
    fn completed_details(&self, details: &str) -> Result<String> {
        Ok(details.to_owned())
    }
}

impl<S> Driver<S> for MultisigDriver<S>
where
    S: MultisigKind,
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
            let backend = federation.multisig_backend().ok_or_else(|| {
                Error::new(
                    ErrorCode::NotSupported,
                    "this build cannot follow multisig operations on this federation",
                )
            })?;
            // An operation made through a backend on another kind of module, by a build that
            // carried that one, means nothing to the backend in place.
            let module = backend.module_kind();
            if record.module != module {
                return Err(Error::new(
                    ErrorCode::NotSupported,
                    format!(
                        "this operation was made with the {} module, and this build's multisig \
                         runs on {module}",
                        record.module
                    ),
                ));
            }
            let client = federation.client(false).await?;
            // The backend's stream holds no client (see `MultisigBackend`), so the guard goes
            // with this call.
            let stream = S::updates(backend.as_ref(), &client, id).await?;
            // The one place this build gets a live state from the backend, `current` included,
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
                format!("unrecognised multisig operation state: {encoded}"),
            )
        })
    }

    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        let wire: S::Wire = serde_json::from_str(json).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("could not decode multisig operation details: {err}"),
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
    S: MultisigKind,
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
    S: MultisigKind,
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

impl MultisigKind for MultisigDepositState {
    type Details = MultisigDepositDetails;
    type Wire = DepositDetailsWire;

    fn updates<'a>(
        backend: &'a dyn MultisigBackend,
        client: &'a Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<Self>>>> {
        backend.deposit_updates(client, id)
    }

    fn encode(&self) -> String {
        match self {
            MultisigDepositState::Created => CREATED.to_owned(),
            MultisigDepositState::Accepted => ACCEPTED.to_owned(),
            MultisigDepositState::Done => DONE.to_owned(),
            MultisigDepositState::Failed { reason } => format!("{FAILED}{reason}"),
        }
    }

    fn parse(encoded: &str) -> Option<Self> {
        if let Some(reason) = encoded.strip_prefix(FAILED) {
            return Some(MultisigDepositState::Failed {
                reason: reason.to_owned(),
            });
        }
        match encoded {
            CREATED => Some(MultisigDepositState::Created),
            ACCEPTED => Some(MultisigDepositState::Accepted),
            DONE => Some(MultisigDepositState::Done),
            _ => None,
        }
    }
}

impl MultisigKind for MultisigTransferState {
    type Details = MultisigTransferDetails;
    type Wire = TransferDetailsWire;

    fn updates<'a>(
        backend: &'a dyn MultisigBackend,
        client: &'a Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<Self>>>> {
        backend.transfer_updates(client, id)
    }

    fn encode(&self) -> String {
        match self {
            MultisigTransferState::Created => CREATED.to_owned(),
            MultisigTransferState::Done => DONE.to_owned(),
            MultisigTransferState::Failed { reason } => format!("{FAILED}{reason}"),
        }
    }

    fn parse(encoded: &str) -> Option<Self> {
        if let Some(reason) = encoded.strip_prefix(FAILED) {
            return Some(MultisigTransferState::Failed {
                reason: reason.to_owned(),
            });
        }
        match encoded {
            CREATED => Some(MultisigTransferState::Created),
            DONE => Some(MultisigTransferState::Done),
            _ => None,
        }
    }
}

impl MultisigKind for MultisigSweepState {
    type Details = MultisigSweepDetails;
    type Wire = SweepDetailsWire;

    fn updates<'a>(
        backend: &'a dyn MultisigBackend,
        client: &'a Client,
        id: UpstreamOperationId,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<Self>>>> {
        backend.sweep_updates(client, id)
    }

    fn encode(&self) -> String {
        match self {
            MultisigSweepState::Created => CREATED.to_owned(),
            MultisigSweepState::Accepted => ACCEPTED.to_owned(),
            MultisigSweepState::Done { amount } => format!("{DONE_MOVING}{}", amount.msats()),
            MultisigSweepState::Failed { reason } => format!("{FAILED}{reason}"),
        }
    }

    fn parse(encoded: &str) -> Option<Self> {
        if let Some(reason) = encoded.strip_prefix(FAILED) {
            return Some(MultisigSweepState::Failed {
                reason: reason.to_owned(),
            });
        }
        if let Some(msats) = encoded.strip_prefix(DONE_MOVING) {
            let amount = Amount::from_msats(msats.parse().ok()?);
            return Some(MultisigSweepState::Done { amount });
        }
        match encoded {
            CREATED => Some(MultisigSweepState::Created),
            ACCEPTED => Some(MultisigSweepState::Accepted),
            _ => None,
        }
    }

    fn completes_details(&self) -> bool {
        matches!(self, MultisigSweepState::Done { .. })
    }

    fn completed_details(&self, details: &str) -> Result<String> {
        let MultisigSweepState::Done { amount } = self else {
            return Ok(details.to_owned());
        };
        let mut wire: SweepDetailsWire = serde_json::from_str(details).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("could not decode multisig operation details: {err}"),
            )
        })?;
        wire.amount_msats = Some(amount.msats());
        serde_json::to_string(&wire).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("could not encode multisig operation details: {err}"),
            )
        })
    }
}

/// [`MultisigDepositDetails`] as it is persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DepositDetailsWire {
    account_id: String,
    amount_msats: u64,
    created_at_epoch_ms: u64,
}

impl From<&MultisigDepositDetails> for DepositDetailsWire {
    fn from(details: &MultisigDepositDetails) -> Self {
        DepositDetailsWire {
            account_id: details.account_id.to_string(),
            amount_msats: details.amount.msats(),
            created_at_epoch_ms: details.created_at.epoch_millis(),
        }
    }
}

impl TryFrom<DepositDetailsWire> for MultisigDepositDetails {
    type Error = Error;

    fn try_from(wire: DepositDetailsWire) -> Result<Self> {
        Ok(MultisigDepositDetails {
            account_id: wire.account_id.parse()?,
            amount: Amount::from_msats(wire.amount_msats),
            created_at: Timestamp::from_epoch_millis(wire.created_at_epoch_ms),
        })
    }
}

/// [`MultisigTransferDetails`] as it is persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TransferDetailsWire {
    account_id: String,
    denomination: u8,
    /// Millisatoshi for bitcoin, the currency's smallest unit for fiat.
    value: u64,
    /// Empty for bitcoin.
    currency: String,
    created_at_epoch_ms: u64,
}

impl From<&MultisigTransferDetails> for TransferDetailsWire {
    fn from(details: &MultisigTransferDetails) -> Self {
        let amount = AmountWire::from(&details.amount);
        TransferDetailsWire {
            account_id: details.account_id.to_string(),
            denomination: amount.denomination,
            value: amount.value,
            currency: amount.currency,
            created_at_epoch_ms: details.created_at.epoch_millis(),
        }
    }
}

impl TryFrom<TransferDetailsWire> for MultisigTransferDetails {
    type Error = Error;

    fn try_from(wire: TransferDetailsWire) -> Result<Self> {
        Ok(MultisigTransferDetails {
            account_id: wire.account_id.parse()?,
            amount: MultisigAmount::try_from(AmountWire {
                denomination: wire.denomination,
                value: wire.value,
                currency: wire.currency,
            })?,
            created_at: Timestamp::from_epoch_millis(wire.created_at_epoch_ms),
        })
    }
}

/// [`MultisigSweepDetails`] as it is persisted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SweepDetailsWire {
    /// Set once the sweep is done.
    amount_msats: Option<u64>,
    created_at_epoch_ms: u64,
}

impl From<&MultisigSweepDetails> for SweepDetailsWire {
    fn from(details: &MultisigSweepDetails) -> Self {
        SweepDetailsWire {
            amount_msats: details.amount.map(Amount::msats),
            created_at_epoch_ms: details.created_at.epoch_millis(),
        }
    }
}

impl TryFrom<SweepDetailsWire> for MultisigSweepDetails {
    type Error = Error;

    fn try_from(wire: SweepDetailsWire) -> Result<Self> {
        Ok(MultisigSweepDetails {
            amount: wire.amount_msats.map(Amount::from_msats),
            created_at: Timestamp::from_epoch_millis(wire.created_at_epoch_ms),
        })
    }
}

#[cfg(test)]
mod tests;
