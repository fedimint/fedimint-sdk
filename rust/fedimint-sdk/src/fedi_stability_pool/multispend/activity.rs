//! Where the multispend facade's operations fall in the activity history: which bucket each of its
//! states lands in, and which figures each of its details records yields, as the tables on
//! [`ActivityStatus`] and [`ActivityItem`](crate::ActivityItem) say.

use crate::activity::{Accounted, Bucket, Figures, Row, detailed};
use crate::operation::Driver;
use crate::{
    ActivityStatus, Direction, MultispendDepositDetails, MultispendDepositState,
    MultispendSweepDetails, MultispendSweepState, MultispendTransferDetails,
    MultispendTransferState, Result,
};

impl Bucket for MultispendDepositState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            MultispendDepositState::Created | MultispendDepositState::Accepted => {
                ActivityStatus::Pending
            }
            MultispendDepositState::Done => ActivityStatus::Success,
            MultispendDepositState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

impl Bucket for MultispendTransferState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            MultispendTransferState::Created => ActivityStatus::Pending,
            MultispendTransferState::Done => ActivityStatus::Success,
            MultispendTransferState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

impl Bucket for MultispendSweepState {
    fn bucket(&self) -> ActivityStatus {
        match self {
            MultispendSweepState::Created | MultispendSweepState::Accepted => {
                ActivityStatus::Pending
            }
            MultispendSweepState::Done { .. } => ActivityStatus::Success,
            MultispendSweepState::Failed { .. } => ActivityStatus::Failed,
        }
    }
}

impl Accounted for MultispendDepositDetails {
    /// Outgoing: the deposit leaves this wallet's balance for the account. The fee for spending
    /// the ecash is not recorded, so it is `None` rather than a guess.
    fn figures(&self) -> Figures {
        Figures {
            amount: Some(self.amount),
            fee: None,
            direction: Some(Direction::Outgoing),
        }
    }
}

impl Accounted for MultispendTransferDetails {
    /// No direction and no fee: the payment moves value between two accounts of the federation,
    /// neither of them this wallet's balance.
    fn figures(&self) -> Figures {
        Figures {
            amount: Some(self.amount),
            fee: None,
            direction: None,
        }
    }
}

impl Accounted for MultispendSweepDetails {
    /// Incoming: the payouts come into this wallet's balance. How much is known once the sweep is
    /// done, and the fee for issuing the ecash is not recorded, so each is `None` rather than a
    /// guess until then.
    fn figures(&self) -> Figures {
        Figures {
            amount: self.amount,
            fee: None,
            direction: Some(Direction::Incoming),
        }
    }
}

impl Row for MultispendDepositState {
    fn figures(driver: &dyn Driver<MultispendDepositState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for MultispendTransferState {
    fn figures(driver: &dyn Driver<MultispendTransferState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

impl Row for MultispendSweepState {
    fn figures(driver: &dyn Driver<MultispendSweepState>, details: &str) -> Result<Figures> {
        detailed(driver, details)
    }
}

#[cfg(test)]
mod tests;
