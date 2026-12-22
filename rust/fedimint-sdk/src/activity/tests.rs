use super::*;

/// A row with the fields this module's tests care about, and defensible
/// filler for the rest.
fn row(
    kind: OperationKind,
    amount: Option<Amount>,
    fee: Option<Amount>,
    direction: Option<Direction>,
    status: ActivityStatus,
    is_final: bool,
) -> ActivityItem {
    ActivityItem {
        operation_id: "0000000000000000000000000000000000000000000000000000000000000000"
            .parse()
            .expect("a valid operation id"),
        kind,
        time: Timestamp::from_epoch_millis(1_700_000_000_000),
        amount,
        fee,
        direction,
        status,
        is_final,
    }
}

#[test]
fn an_uninterpretable_row_may_already_be_final() {
    // The case the `Pending` reading got wrong: a row this build cannot
    // read, that finished long ago. Its outcome is unknown; its finality
    // is not.
    let settled = row(
        OperationKind::Unknown,
        None,
        None,
        None,
        ActivityStatus::Unknown,
        true,
    );
    assert_eq!(settled.status, ActivityStatus::Unknown);
    assert!(settled.is_final);
    assert_ne!(settled.status, ActivityStatus::Pending);

    // And the same status with the other finality, which is the point of
    // keeping the two apart.
    let running = ActivityItem {
        is_final: false,
        ..settled.clone()
    };
    assert_eq!(running.status, settled.status);
    assert_ne!(running, settled);
}

#[test]
fn an_uninterpretable_row_renders_no_numbers() {
    let unknown = row(
        OperationKind::Unknown,
        None,
        None,
        None,
        ActivityStatus::Unknown,
        true,
    );
    assert_eq!(unknown.amount, None);
    assert_eq!(unknown.fee, None);
    assert_eq!(unknown.direction, None);
}

#[test]
fn finality_and_pending_agree_for_interpretable_rows() {
    let pending = row(
        OperationKind::LnSend,
        Some(Amount::from_msats(1_000)),
        None,
        Some(Direction::Outgoing),
        ActivityStatus::Pending,
        false,
    );
    assert_eq!(pending.status == ActivityStatus::Pending, !pending.is_final);

    for status in [
        ActivityStatus::Success,
        ActivityStatus::Failed,
        ActivityStatus::Refunded,
        ActivityStatus::Canceled,
    ] {
        let settled = ActivityItem {
            status,
            is_final: true,
            ..pending.clone()
        };
        assert_eq!(settled.status == ActivityStatus::Pending, !settled.is_final);
    }
}

#[test]
fn outgoing_rows_debit_amount_plus_fee() {
    let sent = row(
        OperationKind::LnSend,
        Some(Amount::from_msats(1_000)),
        Some(Amount::from_msats(10)),
        Some(Direction::Outgoing),
        ActivityStatus::Success,
        true,
    );
    let debited = sent
        .amount
        .and_then(|amount| sent.fee.and_then(|fee| amount.checked_add(fee)));
    assert_eq!(debited, Some(Amount::from_msats(1_010)));
}

#[test]
fn incoming_rows_credit_amount_minus_fee() {
    let received = row(
        OperationKind::LnReceive,
        Some(Amount::from_msats(1_000)),
        Some(Amount::from_msats(10)),
        Some(Direction::Incoming),
        ActivityStatus::Success,
        true,
    );
    // The gross figure is what the payer paid, so the credit is smaller
    // than the row's amount, never the other way round.
    let credited = received
        .amount
        .and_then(|amount| received.fee.and_then(|fee| amount.checked_sub(fee)));
    assert_eq!(credited, Some(Amount::from_msats(990)));
    assert!(credited < received.amount);
}

#[test]
fn a_free_transfer_and_an_unknown_fee_are_different_answers() {
    let free = row(
        OperationKind::LnSend,
        Some(Amount::from_msats(1_000)),
        Some(Amount::from_msats(0)),
        Some(Direction::Outgoing),
        ActivityStatus::Success,
        true,
    );
    let not_yet = ActivityItem {
        fee: None,
        ..free.clone()
    };
    assert_ne!(free.fee, not_yet.fee);
}

#[test]
fn on_chain_rows_are_whole_multiples_of_a_thousand_msats() {
    let deposited = crate::Sats::from_sats(25_000);
    let deposit = row(
        OperationKind::OnchainReceive,
        deposited.to_amount(),
        crate::Sats::from_sats(300).to_amount(),
        Some(Direction::Incoming),
        ActivityStatus::Success,
        true,
    );
    assert_eq!(deposit.amount, Some(Amount::from_msats(25_000_000)));
    assert_eq!(
        deposit.amount.and_then(Amount::to_sats_exact),
        Some(deposited)
    );
    assert_eq!(
        deposit.fee.and_then(Amount::to_sats_exact),
        Some(crate::Sats::from_sats(300))
    );
}

#[test]
fn a_recovery_row_has_no_transfer_to_account_for() {
    let recovery = row(
        OperationKind::Recovery,
        None,
        None,
        None,
        ActivityStatus::Success,
        true,
    );
    assert_eq!(recovery.amount, None);
    assert_eq!(recovery.fee, None);
    assert_eq!(recovery.direction, None);
}
