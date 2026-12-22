//! The two lightning drivers, the backfiller, and the stream helpers they share.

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
use crate::operation::{Backfilled, Backfiller, Driver};
use crate::sdk::SdkInner;
use crate::{Error, ErrorCode, LnReceiveState, LnSendState, Result};

pub(super) use crate::operation::{first_state, settled, until_final};

/// What one upstream send state means for this SDK's own send lifecycle.
///
/// Both generations map most of their states straight across. The second arm is why this is a
/// type rather than an `LnSendState`: upstream reports a rejected funding transaction as an
/// ending, and here it is not one. The value that transaction removed is recovered afterwards,
/// by a separate transaction that can itself fail, so the send stays non-final until that
/// settles and the ending is chosen from what it established. See [`crate::inputs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SendStep {
    /// Hand this state out as it is.
    State(LnSendState),
    /// The funding transaction was rejected. Report the send as still running, settle the
    /// inputs it removed, then end on what that proves: [`LnSendState::Refunded`] when the
    /// value is spendable again, and [`LnSendState::Failed`] when a clean return cannot be
    /// established. One step, two states out; see [`through_settle`] for why the first of them
    /// cannot wait on the second.
    FundingRejected,
}

/// The ending a settled recovery establishes for a payment whose funding was rejected.
///
/// [`LnSendState::Refunded`] promises the value is spendable again, so it is reported only for
/// a restoration that was actually established; anything the evidence leaves undecided is
/// [`LnSendState::Failed`], carrying the reason the recovery could not be proven clean.
fn ending_of((): (), restoration: Restoration) -> LnSendState {
    match restoration {
        Restoration::Restored => LnSendState::Refunded,
        Restoration::Unproven(reason) => LnSendState::Failed { reason },
    }
}

/// Turns a stream of steps into one of states, settling a rejected funding before ending.
///
/// The mechanism, and the reasoning for the two items a rejection becomes, is
/// [`crate::inputs::through_settle`]; this names the two ends of it for a lightning send.
///
/// [`LnSendState::Created`] is the pending state to report: the funding was rejected, so the
/// payment never reached [`Funded`](LnSendState::Funded), and it is still running while its
/// inputs are recovered.
pub(super) fn through_settle(
    stream: impl futures::Stream<Item = Result<SendStep>> + MaybeSend + 'static,
    sdk: Weak<SdkInner>,
    federation_id: FederationId,
    id: OperationId,
) -> BoxStream<'static, Result<LnSendState>> {
    crate::inputs::through_settle(
        stream.map(|step| {
            step.map(|step| match step {
                SendStep::State(state) => crate::inputs::Step::State(state),
                SendStep::FundingRejected => crate::inputs::Step::FundingRejected(()),
            })
        }),
        sdk,
        federation_id,
        id,
        LnSendState::Created,
        ending_of,
    )
}

/// Observes an outgoing lightning payment of either generation, chosen by the record's module.
pub(crate) struct LnSendDriver;

impl Driver<LnSendState> for LnSendDriver {
    fn current<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<LnSendState>> {
        Box::pin(async move {
            if let Some(encoded) = &record.final_state {
                return wire::decode_send_state(encoded);
            }
            first_state(self.subscribe(federation, id, record).await?).await
        })
    }

    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<LnSendState>>>> {
        Box::pin(async move {
            let details = wire::decode_send_details(&record.details)?;
            let stream = match record.module.as_str() {
                #[cfg(feature = "v1-modules")]
                "ln" => v1::subscribe_send(federation, id, &details).await,
                "lnv2" => {
                    v2::subscribe_send(federation, id, record.phase.unwrap_or(0), &details).await
                }
                other => Err(unknown_module(other)),
            }?;
            Ok(settled(stream))
        })
    }

    fn same_state(&self, previous: &LnSendState, next: &LnSendState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &LnSendState) -> Result<String> {
        wire::encode_send_state(state)
    }

    fn decode_state(&self, encoded: &str) -> Result<LnSendState> {
        wire::decode_send_state(encoded)
    }

    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Ok(Box::new(wire::decode_send_details(json)?))
    }
}

/// Observes an incoming lightning payment of either generation.
pub(crate) struct LnReceiveDriver;

impl Driver<LnReceiveState> for LnReceiveDriver {
    fn current<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<LnReceiveState>> {
        Box::pin(async move {
            if let Some(encoded) = &record.final_state {
                return wire::decode_receive_state(encoded);
            }
            first_state(self.subscribe(federation, id, record).await?).await
        })
    }

    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        id: OperationId,
        record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<LnReceiveState>>>> {
        Box::pin(async move {
            let phase = record.phase.unwrap_or(0);
            let stream = match record.module.as_str() {
                #[cfg(feature = "v1-modules")]
                "ln" => v1::subscribe_receive(federation, id, phase, &record.details).await,
                "lnv2" => v2::subscribe_receive(federation, id, phase).await,
                other => Err(unknown_module(other)),
            }?;
            Ok(settled(stream))
        })
    }

    fn same_state(&self, previous: &LnReceiveState, next: &LnReceiveState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &LnReceiveState) -> Result<String> {
        wire::encode_receive_state(state)
    }

    fn decode_state(&self, encoded: &str) -> Result<LnReceiveState> {
        wire::decode_receive_state(encoded)
    }

    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Ok(Box::new(wire::decode_receive_details(json)?))
    }
}

/// Rebuilds a lightning record from the module's own log entry, for either generation.
pub(crate) struct LnBackfiller;

impl Backfiller for LnBackfiller {
    fn backfill(
        &self,
        _id: OperationId,
        module_kind: &str,
        meta: &serde_json::Value,
        created_at: u64,
    ) -> Option<Backfilled> {
        match module_kind {
            #[cfg(feature = "v1-modules")]
            "ln" => v1::backfill(meta, created_at),
            "lnv2" => v2::backfill(meta, created_at),
            _ => None,
        }
    }
}

fn unknown_module(module: &str) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("a lightning record names a module this build cannot observe: {module:?}"),
    )
}

#[cfg(test)]
mod tests;
