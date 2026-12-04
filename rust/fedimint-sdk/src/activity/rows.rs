//! The two tables behind an activity row: which bucket a state lands in, and which figures a
//! details record yields. A facade behind a feature of its own keeps its entries next to it, as
//! `multispend::activity` does.

use crate::operation::Driver;
use crate::{
    ActivityStatus, Amount, DetailedOperationState, Direction, EcashReceiveDetails,
    EcashReceiveState, EcashSendDetails, EcashSendState, Error, ErrorCode, LnReceiveDetails,
    LnReceiveState, LnSendDetails, LnSendState, OnchainReceiveDetails, OnchainReceiveState,
    OnchainSendDetails, OnchainSendState, OperationDetails, OperationState, RecoveryState, Result,
};

/// The three numbers a row carries, as the table on [`ActivityItem`](crate::ActivityItem) fixes
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Figures {
    pub(crate) amount: Option<Amount>,
    pub(crate) fee: Option<Amount>,
    pub(crate) direction: Option<Direction>,
}

impl Figures {
    /// No figures at all: a recovery, or a row whose outcome cannot be read.
    pub(crate) const NONE: Figures = Figures {
        amount: None,
        fee: None,
        direction: None,
    };
}

/// Which bucket a state lands in, exactly as the table on
/// [`ActivityStatus`](crate::ActivityStatus) says.
pub(crate) trait Bucket: OperationState {
    fn bucket(&self) -> ActivityStatus;
}

impl Bucket for EcashSendState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            EcashSendState::Created | EcashSendState::CancelRequested => ActivityStatus::Pending,
            EcashSendState::Redeemed => ActivityStatus::Success,
            EcashSendState::Canceled => ActivityStatus::Canceled,
        }
    }
}

impl Bucket for EcashReceiveState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            EcashReceiveState::Created | EcashReceiveState::Issuing => ActivityStatus::Pending,
            EcashReceiveState::Done => ActivityStatus::Success,
            EcashReceiveState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

impl Bucket for LnSendState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            LnSendState::Created | LnSendState::Funded => ActivityStatus::Pending,
            LnSendState::Success { .. } => ActivityStatus::Success,
            LnSendState::Refunded => ActivityStatus::Refunded,
            LnSendState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

impl Bucket for LnReceiveState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            LnReceiveState::Created
            | LnReceiveState::WaitingForPayment
            | LnReceiveState::Funded => ActivityStatus::Pending,
            LnReceiveState::Claimed => ActivityStatus::Success,
            LnReceiveState::Canceled { .. } => ActivityStatus::Canceled,
            // An invoice that simply lapsed unpaid is not a failure: nothing broke, the payment
            // just never arrived, so it joins the withdrawn-invoice case here.
            LnReceiveState::Expired => ActivityStatus::Canceled,
            LnReceiveState::Failed => ActivityStatus::Failed,
        }
    }
}

impl Bucket for OnchainSendState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            OnchainSendState::Created => ActivityStatus::Pending,
            OnchainSendState::Succeeded { .. } => ActivityStatus::Success,
            OnchainSendState::Refunded { .. } => ActivityStatus::Refunded,
            OnchainSendState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

impl Bucket for OnchainReceiveState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            OnchainReceiveState::Confirmed { .. } => ActivityStatus::Pending,
            OnchainReceiveState::Claimed { .. } => ActivityStatus::Success,
            OnchainReceiveState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

impl Bucket for RecoveryState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            RecoveryState::Running { .. } => ActivityStatus::Pending,
            RecoveryState::Done => ActivityStatus::Success,
            RecoveryState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

/// The figures a details record yields, exactly as the table on
/// [`ActivityItem`](crate::ActivityItem) says.
pub(crate) trait Accounted: OperationDetails {
    fn figures(&self) -> Figures;
}

impl Accounted for EcashSendDetails {
    fn figures(&self) -> Figures {
        Figures {
            amount: Some(self.notes_value),
            fee: Some(self.fee),
            direction: Some(Direction::Outgoing),
        }
    }
}

impl Accounted for EcashReceiveDetails {
    fn figures(&self) -> Figures {
        Figures {
            amount: Some(self.notes_value),
            fee: Some(self.fee),
            direction: Some(Direction::Incoming),
        }
    }
}

impl Accounted for LnSendDetails {
    fn figures(&self) -> Figures {
        Figures {
            amount: Some(self.invoice_amount),
            fee: Some(self.fee),
            direction: Some(Direction::Outgoing),
        }
    }
}

impl Accounted for LnReceiveDetails {
    fn figures(&self) -> Figures {
        Figures {
            amount: Some(self.invoice_amount),
            fee: Some(self.fee),
            direction: Some(Direction::Incoming),
        }
    }
}

impl Accounted for OnchainSendDetails {
    fn figures(&self) -> Figures {
        Figures {
            amount: self.amount.to_amount(),
            fee: Some(self.fee),
            direction: Some(Direction::Outgoing),
        }
    }
}

impl Accounted for OnchainReceiveDetails {
    fn figures(&self) -> Figures {
        Figures {
            amount: self.gross_deposited.to_amount(),
            fee: self.fee,
            direction: Some(Direction::Incoming),
        }
    }
}

/// A state type whose rows the page walk can build: its bucket, and the figures of the record
/// its kind persists.
pub(crate) trait Row: Bucket {
    /// The figures from this kind's details JSON, decoded through its driver.
    fn figures(driver: &dyn Driver<Self>, details: &str) -> Result<Figures>;
}

impl Row for EcashSendState {
    fn figures(driver: &dyn Driver<EcashSendState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for EcashReceiveState {
    fn figures(driver: &dyn Driver<EcashReceiveState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for LnSendState {
    fn figures(driver: &dyn Driver<LnSendState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for LnReceiveState {
    fn figures(driver: &dyn Driver<LnReceiveState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for OnchainSendState {
    fn figures(driver: &dyn Driver<OnchainSendState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for OnchainReceiveState {
    fn figures(driver: &dyn Driver<OnchainReceiveState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for RecoveryState {
    /// A recovery has no details record, so this never touches the driver: `decode_details` on
    /// its driver is `Internal` by contract, and no caller can reach it.
    fn figures(_driver: &dyn Driver<RecoveryState>, _details: &str) -> Result<Figures> {
        Ok(Figures::NONE)
    }
}

/// [`Row::figures`] for a kind that persists a details record.
pub(crate) fn detailed<S>(driver: &dyn Driver<S>, details: &str) -> Result<Figures>
where
    S: DetailedOperationState,
    S::Details: Accounted,
{
    let decoded = driver.decode_details(details)?;
    match decoded.downcast::<S::Details>() {
        Ok(details) => Ok(details.figures()),
        // Unreachable through the page walk, which pairs each kind with its own driver; an
        // `Internal` rather than a panic for the same reason `Operation::details` gives.
        Err(_) => Err(Error::new(
            ErrorCode::Internal,
            "this operation's details record does not match its kind",
        )),
    }
}

#[cfg(test)]
mod tests;
