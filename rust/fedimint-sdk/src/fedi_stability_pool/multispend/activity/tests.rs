use super::*;
use crate::{Amount, Timestamp};

#[test]
fn multispend_states_land_in_their_documented_buckets() {
    let failed = || String::from("refused");
    assert_eq!(
        MultispendDepositState::Accepted.bucket(),
        ActivityStatus::Pending
    );
    assert_eq!(
        MultispendDepositState::Done.bucket(),
        ActivityStatus::Success
    );
    assert_eq!(
        MultispendDepositState::Failed { reason: failed() }.bucket(),
        ActivityStatus::Failed
    );
    assert_eq!(
        MultispendTransferState::Created.bucket(),
        ActivityStatus::Pending
    );
    assert_eq!(
        MultispendTransferState::Done.bucket(),
        ActivityStatus::Success
    );
    assert_eq!(
        MultispendTransferState::Failed { reason: failed() }.bucket(),
        ActivityStatus::Failed
    );
    assert_eq!(
        MultispendSweepState::Accepted.bucket(),
        ActivityStatus::Pending
    );
    assert_eq!(
        MultispendSweepState::Done {
            amount: Amount::from_msats(1)
        }
        .bucket(),
        ActivityStatus::Success
    );
    assert_eq!(
        MultispendSweepState::Failed { reason: failed() }.bucket(),
        ActivityStatus::Failed
    );
}

#[test]
fn multispend_details_yield_what_moved_this_balance_and_which_way() {
    let account_id = "ab".repeat(32).parse().expect("a valid id");
    let created_at = Timestamp::from_epoch_millis(1_700_000_000_000);

    let deposit = MultispendDepositDetails {
        account_id,
        amount: Amount::from_msats(10_000),
        created_at,
    };
    assert_eq!(
        deposit.figures(),
        Figures {
            amount: Some(Amount::from_msats(10_000)),
            fee: None,
            direction: Some(Direction::Outgoing),
        }
    );

    // A payout moves value between two accounts, neither of them this balance.
    let btc = MultispendTransferDetails {
        account_id,
        amount: Amount::from_msats(4_000),
        created_at,
    };
    assert_eq!(
        btc.figures(),
        Figures {
            amount: Some(Amount::from_msats(4_000)),
            fee: None,
            direction: None,
        }
    );

    let sweep = MultispendSweepDetails {
        amount: Some(Amount::from_msats(4_000)),
        created_at,
    };
    assert_eq!(
        sweep.figures(),
        Figures {
            amount: Some(Amount::from_msats(4_000)),
            fee: None,
            direction: Some(Direction::Incoming),
        }
    );
    let running = MultispendSweepDetails {
        amount: None,
        ..sweep
    };
    assert_eq!(running.figures().amount, None);
}
