use super::*;

fn txid(byte: u8) -> TransactionId {
    use fedimint_core::bitcoin::hashes::Hash as _;
    TransactionId::from_byte_array([byte; 32])
}

fn submission(txid: TransactionId, outcome: Outcome) -> Submission {
    Submission { txid, outcome }
}

/// The history a settled rejection-and-recovery actually leaves behind. The executor moves
/// each superseded state into the inactive set, so both transactions appear twice, and
/// counting entries rather than transactions reported every clean recovery as unproven.
#[test]
fn a_superseded_created_is_not_an_unresolved_transaction() {
    let (funding, recovery) = (txid(0xf1), txid(0x2e));
    let history = [
        submission(funding, Outcome::Submitted),
        submission(funding, Outcome::Rejected),
        submission(recovery, Outcome::Submitted),
        submission(recovery, Outcome::Accepted),
    ];
    assert_eq!(
        evidence(&history, false),
        Evidence::Recovery(vec![recovery]),
    );
}

/// Order is not relied on: the inactive set is not returned in transition order.
#[test]
fn the_history_may_arrive_in_any_order() {
    let (funding, recovery) = (txid(0xf1), txid(0x2e));
    let history = [
        submission(recovery, Outcome::Accepted),
        submission(funding, Outcome::Submitted),
        submission(recovery, Outcome::Submitted),
        submission(funding, Outcome::Rejected),
    ];
    assert_eq!(
        evidence(&history, false),
        Evidence::Recovery(vec![recovery]),
    );
}

#[test]
fn a_transaction_with_no_terminal_entry_is_unresolved() {
    let (funding, hanging) = (txid(0xf1), txid(0x2e));
    let history = [
        submission(funding, Outcome::Submitted),
        submission(funding, Outcome::Rejected),
        submission(hanging, Outcome::Submitted),
    ];
    assert!(matches!(evidence(&history, false), Evidence::Unproven(_)));
}

#[test]
fn a_submission_that_gave_up_is_unresolved() {
    let (funding, recovery) = (txid(0xf1), txid(0x2e));
    let history = [
        submission(funding, Outcome::Rejected),
        submission(recovery, Outcome::Accepted),
    ];
    assert!(matches!(evidence(&history, true), Evidence::Unproven(_)));
}

#[test]
fn several_acceptances_after_the_one_rejection_are_all_recovery() {
    // A refund split across per-note transactions, none of which was rejected.
    let funding = txid(0xf1);
    let history = [
        submission(funding, Outcome::Rejected),
        submission(txid(0x01), Outcome::Accepted),
        submission(txid(0x02), Outcome::Accepted),
    ];
    assert_eq!(
        evidence(&history, false),
        Evidence::Recovery(vec![txid(0x01), txid(0x02)]),
    );
}

#[test]
fn a_rejection_with_nothing_accepted_is_unproven() {
    let history = [submission(txid(0xf1), Outcome::Rejected)];
    assert!(matches!(evidence(&history, false), Evidence::Unproven(_)));
}

#[test]
fn a_second_rejection_is_unproven_even_with_an_acceptance() {
    // The bundle-refund-then-per-note path lands here: the value may well be back, and
    // this deliberately refuses to say so rather than guessing.
    let history = [
        submission(txid(0xf1), Outcome::Rejected),
        submission(txid(0x02), Outcome::Rejected),
        submission(txid(0x03), Outcome::Accepted),
    ];
    assert!(matches!(evidence(&history, false), Evidence::Unproven(_)));
}

#[test]
fn the_unproven_reason_is_specific_to_what_was_seen() {
    let funding = txid(0xf1);
    let Evidence::Unproven(never_resolved) = evidence(
        &[
            submission(funding, Outcome::Rejected),
            submission(txid(0x02), Outcome::Submitted),
        ],
        false,
    ) else {
        panic!("an unresolved transaction is unproven");
    };
    let Evidence::Unproven(nothing_back) =
        evidence(&[submission(funding, Outcome::Rejected)], false)
    else {
        panic!("a rejection with no acceptance is unproven");
    };
    assert_ne!(
        never_resolved, nothing_back,
        "the two cases an application would investigate differently read the same"
    );
}

#[test]
fn a_recovery_whose_outputs_all_issued_is_a_restoration() {
    let recovery = txid(0x2e);
    let answers = [(recovery, 0, Ok(())), (recovery, 1, Ok(()))];
    assert_eq!(restoration(&[recovery], &answers), Restoration::Restored);
}

/// The case acceptance alone cannot see: consensus took the transaction, and its mint
/// outputs still ended without producing anything spendable.
#[test]
fn a_recovery_output_that_failed_to_issue_is_unproven() {
    let recovery = txid(0x2e);
    let answers = [
        (recovery, 0, Ok(())),
        (
            recovery,
            1,
            Err("Failed to finalize transaction".to_owned()),
        ),
    ];
    let Restoration::Unproven(why) = restoration(&[recovery], &answers) else {
        panic!("an output that did not issue its notes cannot be a restoration");
    };
    assert!(why.contains("finalize"), "{why}");
}

/// A bounded wait that elapses is an unproven answer like any other, never a restoration.
#[test]
fn an_output_that_never_reported_is_unproven() {
    let recovery = txid(0x2e);
    let answers = [(recovery, 0, Err("it did not report an outcome".to_owned()))];
    assert!(matches!(
        restoration(&[recovery], &answers),
        Restoration::Unproven(_)
    ));
}

#[test]
fn a_recovery_transaction_with_no_outputs_to_ask_about_is_unproven() {
    let recovery = txid(0x2e);
    assert!(matches!(
        restoration(&[recovery], &[]),
        Restoration::Unproven(_)
    ));
}

#[test]
fn every_recovery_transaction_has_to_answer() {
    let (first, second) = (txid(0x01), txid(0x02));
    assert!(
        matches!(
            restoration(&[first, second], &[(first, 0, Ok(()))]),
            Restoration::Unproven(_)
        ),
        "a second recovery transaction that issued nothing was not noticed"
    );
}
