use std::time::Duration;

use futures::stream;
use tokio::sync::oneshot;

use super::*;
use crate::{Amount, LightningRoute, OperationState as _, Preimage};

// Only `LnSendState`'s non-final (`Created`, `Funded`) and final (`Refunded`, `Failed`)
// variants that need no fields are used below; `settled` treats every state the same way
// regardless of which state enum it is instantiated with.

#[tokio::test(flavor = "multi_thread")]
async fn late_subscriber_sees_settled_state_first() {
    let stream: BoxStream<'static, Result<LnSendState>> = Box::pin(
        stream::iter([Ok(LnSendState::Created), Ok(LnSendState::Funded)]).chain(stream::pending()),
    );
    let mut settled_stream = settled(stream);

    let first = settled_stream.next().await;
    assert_eq!(
        first.expect("stream ended").expect("stream errored"),
        LnSendState::Funded
    );

    // The replayed history is exhausted and the tail is still pending, so nothing more
    // should arrive within a settle window.
    let second = tokio::time::timeout(Duration::from_millis(50), settled_stream.next()).await;
    assert!(
        second.is_err(),
        "a second item arrived when none should have"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn transitions_after_the_first_item_are_forwarded() {
    let (tx, rx) = oneshot::channel::<()>();
    let gated = stream::once(async move {
        rx.await.expect("gate sender dropped");
        Ok(LnSendState::Funded)
    });
    let stream: BoxStream<'static, Result<LnSendState>> = Box::pin(
        stream::iter([Ok(LnSendState::Created)])
            .chain(gated)
            .chain(stream::iter([Ok(LnSendState::Refunded)])),
    );
    let mut settled_stream = settled(stream);

    // The settle window elapses waiting for the gated state, so the first pull settles on
    // `Created`.
    let first = settled_stream.next().await;
    assert_eq!(
        first.expect("stream ended").expect("stream errored"),
        LnSendState::Created
    );

    tx.send(()).expect("gate receiver dropped");
    let second = settled_stream.next().await;
    assert_eq!(
        second.expect("stream ended").expect("stream errored"),
        LnSendState::Funded
    );
    let third = settled_stream.next().await;
    assert_eq!(
        third.expect("stream ended").expect("stream errored"),
        LnSendState::Refunded
    );
    assert!(settled_stream.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_ending_in_a_final_state_yields_only_that_state() {
    let stream: BoxStream<'static, Result<LnSendState>> = Box::pin(stream::iter([
        Ok(LnSendState::Created),
        Ok(LnSendState::Funded),
        Ok(LnSendState::Refunded),
    ]));
    let mut settled_stream = settled(stream);

    let first = settled_stream.next().await;
    assert_eq!(
        first.expect("stream ended").expect("stream errored"),
        LnSendState::Refunded
    );
    assert!(settled_stream.next().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_stream_yields_nothing() {
    let stream: BoxStream<'static, Result<LnSendState>> = Box::pin(stream::empty());
    let mut settled_stream = settled(stream);
    assert!(settled_stream.next().await.is_none());

    // `first_state` (what `current` calls on `subscribe`'s stream) turns that into its usual
    // "no state" error.
    let stream: BoxStream<'static, Result<LnSendState>> = Box::pin(stream::empty());
    let err = first_state(stream)
        .await
        .expect_err("an empty stream must not settle");
    assert_eq!(err.code, ErrorCode::Internal);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_step_passes_straight_through() {
    let steps: BoxStream<'static, Result<SendStep>> = Box::pin(stream::iter([
        Ok(SendStep::State(LnSendState::Created)),
        Ok(SendStep::State(LnSendState::Funded)),
    ]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        LnSendState::Created
    );
    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        LnSendState::Funded
    );
    assert!(stream.next().await.is_none());
}

/// The regression this whole path exists for: a rejected funding must reach the settle gate
/// rather than being handed out as an ending. The instance is gone here, so the gate cannot
/// run and reports the federation closed, which is still proof the step went to the gate.
/// Mapping `FundingRejected` back onto `LnSendState::Refunded` would yield a state instead.
#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_funding_goes_to_the_gate_rather_than_ending_the_send() {
    let steps: BoxStream<'static, Result<SendStep>> = Box::pin(stream::iter([
        Ok(SendStep::State(LnSendState::Created)),
        Ok(SendStep::FundingRejected),
    ]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        LnSendState::Created
    );
    // The rejection's own pending state, yielded before the gate is waited on at all.
    assert_eq!(
        stream.next().await.expect("a state").expect("not an error"),
        LnSendState::Created
    );
    let err = stream
        .next()
        .await
        .expect("the rejection produces an ending")
        .expect_err("the gate cannot run without an instance");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

/// Reattaching to an operation whose rejection upstream has already cached: the whole step
/// stream is the rejection, with no earlier state to fall back on. The first item still has
/// to be a non-final state, because `settled` awaits its first item without a timeout and
/// every `Operation::state()` and new subscription goes through that. A stream that waited
/// for the settle before yielding would hang them for as long as the recovery ran.
///
/// The ordering is the testable half of that. How long the gate itself takes cannot be
/// exercised here, because with no instance behind the `Weak` it fails at once instead of
/// waiting; what this pins down is that the pending state comes first regardless.
#[tokio::test(flavor = "multi_thread")]
async fn a_cached_rejection_reports_pending_before_waiting() {
    let steps: BoxStream<'static, Result<SendStep>> =
        Box::pin(stream::iter([Ok(SendStep::FundingRejected)]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    let first = stream
        .next()
        .await
        .expect("a cached rejection still reports where the operation is")
        .expect("not an error");
    assert_eq!(first, LnSendState::Created);
    assert!(
        !first.is_final(),
        "a send whose inputs are still being recovered was reported as finished"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_step_is_forwarded_unchanged() {
    let steps: BoxStream<'static, Result<SendStep>> = Box::pin(stream::iter([Err(Error::new(
        ErrorCode::Internal,
        "upstream went wrong",
    ))]));
    let mut stream = through_settle(steps, Weak::new(), a_federation_id(), an_operation_id());

    let err = stream
        .next()
        .await
        .expect("an item")
        .expect_err("the error is forwarded");
    assert_eq!(err.code, ErrorCode::Internal);
    assert_eq!(err.message, "upstream went wrong");
}

fn a_federation_id() -> FederationId {
    FederationId::dummy()
}

fn an_operation_id() -> OperationId {
    OperationId([0x11; 32])
}

#[test]
fn send_driver_decodes_what_it_encodes() {
    let driver = LnSendDriver;
    let preimage: Preimage = "11".repeat(32).parse().expect("a preimage");
    for state in [
        LnSendState::Created,
        LnSendState::Funded,
        LnSendState::Success {
            preimage,
            fee: Amount::from_msats(1_050),
            route: LightningRoute::Internal,
        },
        LnSendState::Refunded,
        LnSendState::Failed {
            reason: "gone".to_owned(),
        },
    ] {
        let encoded = driver.encode_state(&state).expect("encode");
        assert_eq!(driver.decode_state(&encoded).expect("decode"), state);
    }
}

#[test]
fn receive_driver_decodes_what_it_encodes() {
    let driver = LnReceiveDriver;
    for state in [
        LnReceiveState::Created,
        LnReceiveState::WaitingForPayment,
        LnReceiveState::Funded,
        LnReceiveState::Claimed,
        LnReceiveState::Canceled {
            reason: "withdrawn".to_owned(),
        },
        LnReceiveState::Expired,
        LnReceiveState::Failed,
    ] {
        let encoded = driver.encode_state(&state).expect("encode");
        assert_eq!(driver.decode_state(&encoded).expect("decode"), state);
    }
}
