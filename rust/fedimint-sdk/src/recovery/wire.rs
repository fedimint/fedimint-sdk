//! The persisted form of a recovery attempt's state.
//!
//! Progress is not part of it: a running attempt's wire form carries no fields and always decodes
//! with `progress: None`. The live figure comes from the recovery watcher, never from storage.

use serde::{Deserialize, Serialize};

use crate::{Error, ErrorCode, RecoveryState, Result};

/// [`RecoveryState`] as stored on `OperationRecord::final_state`.
#[derive(Debug, Serialize, Deserialize)]
enum RecoveryStateWire {
    Running,
    Done,
    Failed { reason: String },
}

pub(super) fn encode_state(state: &RecoveryState) -> Result<String> {
    let wire = match state {
        RecoveryState::Running { .. } => RecoveryStateWire::Running,
        RecoveryState::Done => RecoveryStateWire::Done,
        RecoveryState::Failed { reason } => RecoveryStateWire::Failed {
            reason: reason.clone(),
        },
    };
    serde_json::to_string(&wire).map_err(encode_error)
}

pub(super) fn decode_state(encoded: &str) -> Result<RecoveryState> {
    let wire: RecoveryStateWire = serde_json::from_str(encoded).map_err(decode_error)?;
    Ok(match wire {
        RecoveryStateWire::Running => RecoveryState::Running { progress: None },
        RecoveryStateWire::Done => RecoveryState::Done,
        RecoveryStateWire::Failed { reason } => RecoveryState::Failed { reason },
    })
}

fn encode_error(err: serde_json::Error) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("could not encode a recovery record: {err}"),
    )
}

fn decode_error(err: serde_json::Error) -> Error {
    Error::new(
        ErrorCode::Internal,
        format!("could not decode a recovery record: {err}"),
    )
}

#[cfg(test)]
mod tests;
