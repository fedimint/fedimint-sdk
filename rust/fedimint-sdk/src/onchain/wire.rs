//! The persisted shapes of the on-chain facade: details records and final states as JSON.
//!
//! These are storage format: a record written through this file has to read through every later
//! version of it. A field added later must be `Option` with `#[serde(default)]`, and a field is
//! never renamed, removed or made required.

use serde::{Deserialize, Serialize};

use crate::{
    Address, Amount, Error, ErrorCode, OnchainReceiveDetails, OnchainReceiveFeeBreakdown,
    OnchainReceiveState, OnchainSendDetails, OnchainSendState, Result, Sats, Timestamp, Txid,
};

/// [`OnchainSendDetails`] as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OnchainSendDetailsWire {
    pub(super) address: String,
    pub(super) amount_sats: u64,
    pub(super) fee_msats: u64,
    pub(super) total_msats: u64,
    pub(super) created_at: u64,
}

impl From<&OnchainSendDetails> for OnchainSendDetailsWire {
    fn from(details: &OnchainSendDetails) -> OnchainSendDetailsWire {
        OnchainSendDetailsWire {
            address: details.address.to_string(),
            amount_sats: details.amount.sats(),
            fee_msats: details.fee.msats(),
            total_msats: details.total.msats(),
            created_at: details.created_at.epoch_millis(),
        }
    }
}

impl TryFrom<OnchainSendDetailsWire> for OnchainSendDetails {
    type Error = Error;

    fn try_from(wire: OnchainSendDetailsWire) -> Result<OnchainSendDetails> {
        Ok(OnchainSendDetails {
            address: parse_address(&wire.address)?,
            amount: Sats::from_sats(wire.amount_sats),
            fee: Amount::from_msats(wire.fee_msats),
            total: Amount::from_msats(wire.total_msats),
            created_at: Timestamp::from_epoch_millis(wire.created_at),
        })
    }
}

/// [`OnchainReceiveFeeBreakdown`] as stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ReceiveFeeBreakdownWire {
    pub(super) peg_in_msats: u64,
    pub(super) network_claim_msats: u64,
    pub(super) primary_module_msats: u64,
    pub(super) dust_msats: u64,
}

impl From<&OnchainReceiveFeeBreakdown> for ReceiveFeeBreakdownWire {
    fn from(breakdown: &OnchainReceiveFeeBreakdown) -> ReceiveFeeBreakdownWire {
        ReceiveFeeBreakdownWire {
            peg_in_msats: breakdown.peg_in.msats(),
            network_claim_msats: breakdown.network_claim.msats(),
            primary_module_msats: breakdown.primary_module.msats(),
            dust_msats: breakdown.dust.msats(),
        }
    }
}

impl From<ReceiveFeeBreakdownWire> for OnchainReceiveFeeBreakdown {
    fn from(wire: ReceiveFeeBreakdownWire) -> OnchainReceiveFeeBreakdown {
        OnchainReceiveFeeBreakdown {
            peg_in: Amount::from_msats(wire.peg_in_msats),
            network_claim: Amount::from_msats(wire.network_claim_msats),
            primary_module: Amount::from_msats(wire.primary_module_msats),
            dust: Amount::from_msats(wire.dust_msats),
        }
    }
}

/// [`OnchainReceiveDetails`] as stored, plus the three private fields. When a record is
/// written and what changes in it afterwards is described in `super::deposits`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OnchainReceiveDetailsWire {
    pub(super) address: String,
    pub(super) txid: String,
    pub(super) gross_deposited_sats: u64,
    pub(super) fee_msats: Option<u64>,
    pub(super) fee_breakdown: Option<ReceiveFeeBreakdownWire>,
    pub(super) net_credit_msats: Option<u64>,
    pub(super) created_at: u64,
    /// walletv2 only: the upstream operation the claim the record follows runs under. Not part
    /// of the public record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) upstream_operation_id: Option<String>,
    /// walletv2 only: the event-log position a search for another claim of the same deposit
    /// starts from, which is the beginning of the log when absent. Not part of the public record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) event_cursor: Option<u64>,
    /// walletv2 only: which output of [`txid`](Self::txid) paid the address. Not part of the
    /// public record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) vout: Option<u32>,
}

impl From<&OnchainReceiveDetails> for OnchainReceiveDetailsWire {
    fn from(details: &OnchainReceiveDetails) -> OnchainReceiveDetailsWire {
        OnchainReceiveDetailsWire {
            address: details.address.to_string(),
            txid: details.txid.to_string(),
            gross_deposited_sats: details.gross_deposited.sats(),
            fee_msats: details.fee.map(Amount::msats),
            fee_breakdown: details
                .fee_breakdown
                .as_ref()
                .map(ReceiveFeeBreakdownWire::from),
            net_credit_msats: details.net_credit.map(Amount::msats),
            created_at: details.created_at.epoch_millis(),
            upstream_operation_id: None,
            event_cursor: None,
            vout: None,
        }
    }
}

impl TryFrom<OnchainReceiveDetailsWire> for OnchainReceiveDetails {
    type Error = Error;

    fn try_from(wire: OnchainReceiveDetailsWire) -> Result<OnchainReceiveDetails> {
        Ok(OnchainReceiveDetails {
            address: parse_address(&wire.address)?,
            txid: parse_txid(&wire.txid)?,
            gross_deposited: Sats::from_sats(wire.gross_deposited_sats),
            fee: wire.fee_msats.map(Amount::from_msats),
            fee_breakdown: wire.fee_breakdown.map(OnchainReceiveFeeBreakdown::from),
            net_credit: wire.net_credit_msats.map(Amount::from_msats),
            created_at: Timestamp::from_epoch_millis(wire.created_at),
        })
    }
}

/// [`OnchainSendState`] as stored on `OperationRecord::final_state`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum OnchainSendStateWire {
    Created,
    Succeeded { txid: String },
    Refunded { reason: String },
    Failed { reason: String },
}

/// [`OnchainReceiveState`] as stored on `OperationRecord::final_state`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum OnchainReceiveStateWire {
    Confirmed {
        txid: String,
        gross_deposited_sats: u64,
    },
    Claimed {
        txid: String,
        gross_deposited_sats: u64,
        net_credit_msats: u64,
    },
    Failed {
        reason: String,
    },
}

pub(super) fn encode_send_state(state: &OnchainSendState) -> Result<String> {
    let wire = match state {
        OnchainSendState::Created => OnchainSendStateWire::Created,
        OnchainSendState::Succeeded { txid } => OnchainSendStateWire::Succeeded {
            txid: txid.to_string(),
        },
        OnchainSendState::Refunded { reason } => OnchainSendStateWire::Refunded {
            reason: reason.clone(),
        },
        OnchainSendState::Failed { reason } => OnchainSendStateWire::Failed {
            reason: reason.clone(),
        },
    };
    serde_json::to_string(&wire).map_err(encode_error)
}

pub(super) fn decode_send_state(encoded: &str) -> Result<OnchainSendState> {
    let wire: OnchainSendStateWire = serde_json::from_str(encoded).map_err(decode_error)?;
    Ok(match wire {
        OnchainSendStateWire::Created => OnchainSendState::Created,
        OnchainSendStateWire::Succeeded { txid } => OnchainSendState::Succeeded {
            txid: parse_txid(&txid)?,
        },
        OnchainSendStateWire::Refunded { reason } => OnchainSendState::Refunded { reason },
        OnchainSendStateWire::Failed { reason } => OnchainSendState::Failed { reason },
    })
}

pub(super) fn encode_receive_state(state: &OnchainReceiveState) -> Result<String> {
    let wire = match state {
        OnchainReceiveState::Confirmed {
            txid,
            gross_deposited,
        } => OnchainReceiveStateWire::Confirmed {
            txid: txid.to_string(),
            gross_deposited_sats: gross_deposited.sats(),
        },
        OnchainReceiveState::Claimed {
            txid,
            gross_deposited,
            net_credit,
        } => OnchainReceiveStateWire::Claimed {
            txid: txid.to_string(),
            gross_deposited_sats: gross_deposited.sats(),
            net_credit_msats: net_credit.msats(),
        },
        OnchainReceiveState::Failed { reason } => OnchainReceiveStateWire::Failed {
            reason: reason.clone(),
        },
    };
    serde_json::to_string(&wire).map_err(encode_error)
}

pub(super) fn decode_receive_state(encoded: &str) -> Result<OnchainReceiveState> {
    let wire: OnchainReceiveStateWire = serde_json::from_str(encoded).map_err(decode_error)?;
    Ok(match wire {
        OnchainReceiveStateWire::Confirmed {
            txid,
            gross_deposited_sats,
        } => OnchainReceiveState::Confirmed {
            txid: parse_txid(&txid)?,
            gross_deposited: Sats::from_sats(gross_deposited_sats),
        },
        OnchainReceiveStateWire::Claimed {
            txid,
            gross_deposited_sats,
            net_credit_msats,
        } => OnchainReceiveState::Claimed {
            txid: parse_txid(&txid)?,
            gross_deposited: Sats::from_sats(gross_deposited_sats),
            net_credit: Amount::from_msats(net_credit_msats),
        },
        OnchainReceiveStateWire::Failed { reason } => OnchainReceiveState::Failed { reason },
    })
}

pub(super) fn decode_send_details(json: &str) -> Result<OnchainSendDetails> {
    let wire: OnchainSendDetailsWire = serde_json::from_str(json).map_err(decode_error)?;
    OnchainSendDetails::try_from(wire)
}

pub(super) fn decode_receive_details(json: &str) -> Result<OnchainReceiveDetails> {
    OnchainReceiveDetails::try_from(decode_receive_wire(json)?)
}

pub(super) fn decode_receive_wire(json: &str) -> Result<OnchainReceiveDetailsWire> {
    serde_json::from_str(json).map_err(decode_error)
}

pub(super) fn encode_receive_wire(wire: &OnchainReceiveDetailsWire) -> Result<String> {
    serde_json::to_string(wire).map_err(encode_error)
}

pub(super) fn encode_send_wire(wire: &OnchainSendDetailsWire) -> Result<String> {
    serde_json::to_string(wire).map_err(encode_error)
}

fn parse_address(text: &str) -> Result<Address> {
    text.parse().map_err(|err: Error| {
        Error::new(
            ErrorCode::Internal,
            format!("a stored address does not parse: {err}"),
        )
    })
}

fn parse_txid(text: &str) -> Result<Txid> {
    text.parse().map_err(|err: Error| {
        Error::new(
            ErrorCode::Internal,
            format!("a stored transaction id does not parse: {err}"),
        )
    })
}

fn encode_error(err: serde_json::Error) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("could not encode an on-chain record: {err}"),
    )
}

fn decode_error(err: serde_json::Error) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("could not decode an on-chain record: {err}"),
    )
}

#[cfg(test)]
mod tests;
