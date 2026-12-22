use super::*;
use crate::federation::FederationInner;
use crate::operation::kinds;
use crate::{Amount, OperationState as _, Sats, Txid};

fn a_federation_id() -> FederationId {
    FederationId::dummy()
}

fn an_operation_id() -> OperationId {
    OperationId([0x11; 32])
}

fn a_rejection() -> String {
    "the federation rejected the funding transaction".to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_step_passes_straight_through() {
    let steps: BoxStream<'static, Result<SendStep>> = Box::pin(futures::stream::iter([
        Ok(SendStep::State(OnchainSendState::Created)),
        Ok(SendStep::State(OnchainSendState::Succeeded {
            txid: a_txid(),
        })),
    ]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        OnchainSendState::Created
    );
    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        OnchainSendState::Succeeded { txid: a_txid() }
    );
    assert!(stream.next().await.is_none());
}

/// The regression this path exists for, on the wallet side: a rejected funding must reach
/// the settle gate rather than being handed out as an ending. The instance is gone here, so
/// the gate cannot run and reports the federation closed, which is still proof the step went
/// to the gate. Mapping the rejection back onto `Refunded` would yield a state instead —
/// and would persist it, since `Refunded` is final.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_funding_goes_to_the_gate_rather_than_ending_the_withdrawal() {
    let steps: BoxStream<'static, Result<SendStep>> = Box::pin(futures::stream::iter([
        Ok(SendStep::State(OnchainSendState::Created)),
        Ok(SendStep::FundingRejected {
            reason: a_rejection(),
        }),
    ]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        OnchainSendState::Created
    );
    // The rejection's own pending state, yielded before the gate is waited on at all.
    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        OnchainSendState::Created
    );
    let err = stream
        .next()
        .await
        .expect("the rejection produces an ending")
        .expect_err("the gate cannot run without an instance");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

/// Reattaching to a withdrawal whose rejection upstream has already cached: the whole step
/// stream is the rejection, with no earlier state to fall back on. The first item still has
/// to be a non-final state, because `settled` awaits its first item without a timeout and
/// every `Operation::state()` and new subscription goes through that.
#[tokio::test(flavor = "multi_thread")]
async fn a_cached_rejection_reports_pending_before_waiting() {
    let steps: BoxStream<'static, Result<SendStep>> =
        Box::pin(futures::stream::iter([Ok(SendStep::FundingRejected {
            reason: a_rejection(),
        })]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    let first = stream
        .next()
        .await
        .expect("a cached rejection still reports where the withdrawal is")
        .expect("not an error");
    assert_eq!(first, OnchainSendState::Created);
    assert!(
        !first.is_final(),
        "a withdrawal whose inputs are still being recovered was reported as finished"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_step_is_forwarded_unchanged() {
    let steps: BoxStream<'static, Result<SendStep>> = Box::pin(futures::stream::iter([Err(
        Error::new(ErrorCode::Internal, "upstream went wrong"),
    )]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    let err = stream
        .next()
        .await
        .expect("an item")
        .expect_err("the error is forwarded");
    assert_eq!(err.code, ErrorCode::Internal);
    assert_eq!(err.message, "upstream went wrong");
}

/// What a `current` read does with a recovery that has already settled.
///
/// This is the composition `OnchainSendDriver::current` is, for both generations: a fresh
/// subscription per read, through `settled`, taking the first item. The states here are what
/// the gate produces once a rejection has been settled — the pending state, then the ending
/// — so what is under test is that a read finds the ending rather than stopping at the
/// pending state in front of it.
///
/// Read twice, because that is how an application that never subscribes observes an
/// operation: each read builds its own stream and nothing is retained between them, so the
/// second must answer exactly as the first did. Nothing is persisted by either, which is
/// what makes a `current` that could not see past the rejection stay pending for ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_current_read_sees_a_recovery_that_has_already_settled() {
    let restored = || -> BoxStream<'static, Result<OnchainSendState>> {
        Box::pin(futures::stream::iter([
            Ok(OnchainSendState::Created),
            Ok(OnchainSendState::Created),
            Ok(OnchainSendState::Refunded {
                reason: a_rejection(),
            }),
        ]))
    };
    for read in 1..=2 {
        let state = first_state(settled(restored())).await.expect("a state");
        assert_eq!(
            state,
            OnchainSendState::Refunded {
                reason: a_rejection(),
            },
            "read {read} did not see the established restoration"
        );
    }

    // The other ending a settled recovery can establish reads back the same way.
    let unproven = || -> BoxStream<'static, Result<OnchainSendState>> {
        Box::pin(futures::stream::iter([
            Ok(OnchainSendState::Created),
            Ok(OnchainSendState::Created),
            Ok(OnchainSendState::Failed {
                reason: "a recovery output never issued its notes".to_owned(),
            }),
        ]))
    };
    for read in 1..=2 {
        let state = first_state(settled(unproven())).await.expect("a state");
        assert_eq!(
            state,
            OnchainSendState::Failed {
                reason: "a recovery output never issued its notes".to_owned(),
            },
            "read {read} did not see the failed recovery"
        );
    }
}

/// And a recovery still running reads as pending, which is the half the bounded-read rule is
/// about: the gate's pending state is there, the ending is not yet, and the drain gives up on
/// it rather than waiting out a recovery measured in consensus rounds.
#[tokio::test(flavor = "multi_thread")]
async fn a_current_read_of_a_running_recovery_reports_pending() {
    let stream: BoxStream<'static, Result<OnchainSendState>> = Box::pin(
        futures::stream::iter([Ok(OnchainSendState::Created), Ok(OnchainSendState::Created)])
            .chain(futures::stream::pending()),
    );
    let state = first_state(settled(stream)).await.expect("a state");
    assert_eq!(state, OnchainSendState::Created);
    assert!(
        !state.is_final(),
        "a withdrawal whose recovery is still running was reported as finished"
    );
}

/// The two endings a settled recovery can establish, and which reason each carries.
#[test]
fn a_settled_recovery_chooses_the_ending_and_the_reason_with_it() {
    // Established: the ordinary "rejected, try again" ending, reporting why the federation
    // refused the funding.
    assert_eq!(
        ending_of(a_rejection(), Restoration::Restored),
        OnchainSendState::Refunded {
            reason: a_rejection(),
        }
    );

    // Not established: the ending that cannot say where the funds are, reporting why the
    // return could not be proven rather than why the funding was refused.
    assert_eq!(
        ending_of(
            a_rejection(),
            Restoration::Unproven("a recovery output never issued its notes".to_owned()),
        ),
        OnchainSendState::Failed {
            reason: "a recovery output never issued its notes".to_owned(),
        }
    );
}

fn a_txid() -> Txid {
    "0000000000000000000000000000000000000000000000000000000000000000"
        .parse()
        .expect("a well-formed transaction id")
}

#[test]
fn send_driver_decodes_what_it_encodes() {
    let driver = OnchainSendDriver;
    for state in [
        OnchainSendState::Created,
        OnchainSendState::Succeeded { txid: a_txid() },
        OnchainSendState::Refunded {
            reason: "the federation rejected the funding transaction".to_owned(),
        },
        OnchainSendState::Failed {
            reason: "the funding was accepted but no transaction came of it".to_owned(),
        },
    ] {
        let encoded = driver.encode_state(&state).expect("encode");
        assert_eq!(driver.decode_state(&encoded).expect("decode"), state);
    }
}

#[test]
fn receive_driver_decodes_what_it_encodes() {
    let driver = OnchainReceiveDriver;
    for state in [
        OnchainReceiveState::Confirmed {
            txid: a_txid(),
            gross_deposited: Sats::from_sats(100_000),
        },
        OnchainReceiveState::Claimed {
            txid: a_txid(),
            gross_deposited: Sats::from_sats(100_000),
            net_credit: Amount::from_msats(99_998_500),
        },
        OnchainReceiveState::Failed {
            reason: "the claim was accepted but its notes could not be issued".to_owned(),
        },
    ] {
        let encoded = driver.encode_state(&state).expect("encode");
        assert_eq!(driver.decode_state(&encoded).expect("decode"), state);
    }
}

/// A record naming a wallet module this build does not know is `Internal` from `current`.
/// The federation here is detached with no client at all, which is what proves the module
/// check runs before the client is ever taken: were it the other way round, this would
/// report `FederationClosed` instead.
#[tokio::test(flavor = "multi_thread")]
async fn a_driver_on_an_unknown_module_reports_internal_from_current() {
    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, false);
    let record = OperationRecord {
        schema_version: crate::operation::READABLE_STATE_SCHEMA,
        kind: kinds::ONCHAIN_RECEIVE.to_owned(),
        module: "made_up_wallet_module".to_owned(),
        created_at: 0,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let err = OnchainReceiveDriver
        .current(&federation, OperationId::new_random(), &record)
        .await
        .expect_err("an unknown module cannot be observed");
    assert_eq!(err.code, ErrorCode::Internal);
}
