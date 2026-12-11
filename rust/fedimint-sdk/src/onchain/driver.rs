//! The two on-chain drivers and the backfiller, chosen by the record's module.

use std::any::Any;
use std::sync::Weak;

use fedimint_core::config::FederationId;
use fedimint_core::core::OperationId;
use fedimint_core::task::MaybeSend;
use fedimint_core::util::{BoxFuture, BoxStream};
use futures::StreamExt as _;

#[cfg(feature = "v1-modules")]
use super::v1;
use super::{v2, wire};
use crate::db::OperationRecord;
use crate::federation::FederationInner;
use crate::inputs::Restoration;
use crate::operation::{Backfilled, Backfiller, Driver, first_state, settled};
use crate::sdk::SdkInner;
use crate::{Error, ErrorCode, OnchainReceiveState, OnchainSendState, Result};

/// What one upstream withdrawal state means for this SDK's own send lifecycle.
///
/// The counterpart of `lightning::driver::SendStep`, for the same reason: both wallet
/// generations report a rejected funding transaction as an ending, and here it is not one. The
/// value that transaction removed is recovered afterwards, by a separate transaction that can
/// itself fail, so the withdrawal stays non-final until that settles and the ending is chosen
/// from what it established. See [`crate::inputs`].
///
/// Unlike the lightning step this carries a reason, because a wallet module names its rejection
/// and [`OnchainSendState::Refunded`] has somewhere to put it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SendStep {
    /// Hand this state out as it is.
    State(OnchainSendState),
    /// The funding transaction was rejected, for this reason. Report the withdrawal as still
    /// running, settle the inputs it removed, then end on what that proves.
    FundingRejected { reason: String },
}

/// The ending a settled recovery establishes for a withdrawal whose funding was rejected.
///
/// The two reasons are about different things, and which one survives says which ending this
/// is. [`OnchainSendState::Refunded`] is the ordinary "rejected, try again" outcome, so it
/// carries `rejection`, the federation's own reason for refusing the funding — that is what the
/// withdrawal is reporting. [`OnchainSendState::Failed`] is the outcome that cannot say where
/// the funds are, so it carries the recovery's reason instead: what the withdrawal is reporting
/// there is the failure to establish a clean return, not the original refusal.
pub(super) fn ending_of(rejection: String, restoration: Restoration) -> OnchainSendState {
    match restoration {
        Restoration::Restored => OnchainSendState::Refunded { reason: rejection },
        Restoration::Unproven(reason) => OnchainSendState::Failed { reason },
    }
}

/// Turns a stream of withdrawal steps into one of states, settling a rejected funding first.
///
/// The mechanism, and the reasoning for the two items a rejection becomes, is
/// [`crate::inputs::through_settle`]; this names the two ends of it for an on-chain withdrawal.
///
/// [`OnchainSendState::Created`] is the pending state to report: the funding was rejected, so
/// the federation never went on to assemble a transaction, and the withdrawal is still running
/// while its inputs are recovered.
pub(super) fn through_settle(
    steps: impl futures::Stream<Item = Result<SendStep>> + MaybeSend + 'static,
    sdk: Weak<SdkInner>,
    federation_id: FederationId,
    id: OperationId,
) -> BoxStream<'static, Result<OnchainSendState>> {
    crate::inputs::through_settle(
        steps.map(|step| {
            step.map(|step| match step {
                SendStep::State(state) => crate::inputs::Step::State(state),
                SendStep::FundingRejected { reason } => {
                    crate::inputs::Step::FundingRejected(reason)
                }
            })
        }),
        sdk,
        federation_id,
        id,
        OnchainSendState::Created,
        ending_of,
    )
}

/// Observes an on-chain withdrawal of either wallet module generation, chosen by the record's
/// module.
pub(crate) struct OnchainSendDriver;

impl Driver<OnchainSendState> for OnchainSendDriver {
    fn current<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<OnchainSendState>> {
        Box::pin(async move {
            if let Some(encoded) = &record.final_state {
                return wire::decode_send_state(encoded);
            }
            // Both generations reach their current state the same way, through the first item
            // of their own subscription. `settled` is what makes that a bounded read: it yields
            // the first item as it comes and then drains for as long as the states keep being
            // non-final, one `CURRENT_STATE_SETTLE` window at a time.
            //
            // walletv2 used to have a separate path here, its module's own final-state await
            // under a timeout. That could not see past a funding rejection: upstream's cached
            // outcome stays `Aborted` however the recovery ended, so the rejection had to be
            // reported as still running, and an application that only ever polled
            // `Operation::state()` never left `Created` — no subscription ran to settle the
            // rejection, and with no ending nothing was persisted to read back, across restarts
            // included. Going through the subscription puts the settle gate on this path too:
            // a recovery still running still reports `Created`, because the drain times out on
            // the gate's pending state, and one that has finished reports the ending it
            // established, because the gate has it ready.
            //
            // The unknown-module check lives in `subscribe`, which makes it before taking a
            // client, so a record naming a module this build cannot observe still fails here
            // without one.
            first_state(self.subscribe(federation, id, record).await?).await
        })
    }

    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<OnchainSendState>>>> {
        Box::pin(async move {
            let stream = match record.module.as_str() {
                #[cfg(feature = "v1-modules")]
                "wallet" => v1::subscribe_withdraw(federation, id).await,
                "walletv2" => v2::subscribe_send(federation, id).await,
                other => Err(unknown_module(other)),
            }?;
            Ok(settled(stream))
        })
    }

    fn same_state(&self, previous: &OnchainSendState, next: &OnchainSendState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &OnchainSendState) -> Result<String> {
        wire::encode_send_state(state)
    }

    fn decode_state(&self, encoded: &str) -> Result<OnchainSendState> {
        wire::decode_send_state(encoded)
    }

    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Ok(Box::new(wire::decode_send_details(json)?))
    }
}

/// Observes an on-chain deposit of either wallet module generation.
pub(crate) struct OnchainReceiveDriver;

impl Driver<OnchainReceiveState> for OnchainReceiveDriver {
    fn current<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<OnchainReceiveState>> {
        Box::pin(async move {
            if let Some(encoded) = &record.final_state {
                return wire::decode_receive_state(encoded);
            }
            match record.module.as_str() {
                #[cfg(feature = "v1-modules")]
                "wallet" => first_state(self.subscribe(federation, id, record).await?).await,
                "walletv2" => v2::current_receive(federation, id).await,
                other => Err(unknown_module(other)),
            }
        })
    }

    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<OnchainReceiveState>>>> {
        Box::pin(async move {
            let stream = match record.module.as_str() {
                #[cfg(feature = "v1-modules")]
                "wallet" => v1::subscribe_deposit(federation, id).await,
                "walletv2" => v2::subscribe_receive(federation, id).await,
                other => Err(unknown_module(other)),
            }?;
            Ok(settled(stream))
        })
    }

    fn same_state(&self, previous: &OnchainReceiveState, next: &OnchainReceiveState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &OnchainReceiveState) -> Result<String> {
        wire::encode_receive_state(state)
    }

    fn decode_state(&self, encoded: &str) -> Result<OnchainReceiveState> {
        wire::decode_receive_state(encoded)
    }

    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Ok(Box::new(wire::decode_receive_details(json)?))
    }
}

/// Rebuilds an on-chain record from the wallet module's own log entry, for either generation.
pub(crate) struct OnchainBackfiller;

impl Backfiller for OnchainBackfiller {
    fn backfill(
        &self,
        id: OperationId,
        module_kind: &str,
        meta: &serde_json::Value,
        created_at: u64,
    ) -> Option<Backfilled> {
        match module_kind {
            #[cfg(feature = "v1-modules")]
            "wallet" => v1::backfill(id, meta, created_at),
            "walletv2" => v2::backfill(id, meta, created_at),
            _ => None,
        }
    }
}

fn unknown_module(module: &str) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("a record names a wallet module this build does not know: {module:?}"),
    )
}

#[cfg(test)]
mod tests;
