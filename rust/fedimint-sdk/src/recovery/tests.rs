use super::*;
use crate::db::{OperationRecord, StoredCapabilities, StoredNetwork};
use crate::operation::kinds;
use crate::{ErrorCode, Storage};

#[test]
fn recovery_state_running_is_not_final() {
    assert!(!RecoveryState::Running { progress: None }.is_final());
}

#[test]
fn recovery_state_done_is_final() {
    assert!(RecoveryState::Done.is_final());
}

#[test]
fn recovery_state_failed_is_final() {
    assert!(
        RecoveryState::Failed {
            reason: String::new(),
        }
        .is_final()
    );
}

#[test]
fn recovery_state_running_is_not_complete() {
    assert!(!RecoveryState::Running { progress: None }.is_complete());
}

#[test]
fn recovery_state_done_is_complete() {
    assert!(RecoveryState::Done.is_complete());
}

/// The whole point of having two predicates: a stopped recovery is
/// final as an operation and incomplete as a recovery, so the
/// federation stays locked. Gating a spend on `is_final` would unlock
/// an incompletely restored wallet.
#[test]
fn recovery_state_failed_is_final_but_not_complete() {
    let stopped = RecoveryState::Failed {
        reason: "guardian went away mid-rescan".to_string(),
    };
    assert!(stopped.is_final());
    assert!(!stopped.is_complete());
}

/// A real, in-memory instance: `recovery_status` and `resume_recovery` read and write the
/// root store through a genuine `SdkInner`, and there is no cheaper way to get one here than
/// the public builder, exactly as `engine`'s own tests do.
async fn detached_sdk() -> Sdk {
    Sdk::builder()
        .storage(Storage::in_memory())
        .build()
        .await
        .expect("an instance opens")
}

/// Plants an open federation with no live client, so the lifecycle calls that read only
/// records can be tested natively. Mirrors `sdk::tests::building::plant_closed_federation`,
/// which cannot be reused from here: it is private to that module.
async fn plant_open_federation(sdk: &Sdk, id: fedimint_core::config::FederationId) {
    let record = FederationRecord {
        invite: fedimint_core::invite_code::InviteCode::new(
            fedimint_core::util::SafeUrl::parse("wss://guardian.example:5000")
                .expect("a valid url"),
            fedimint_core::PeerId::from(0),
            id,
            None,
        ),
        network: StoredNetwork::Regtest,
        status: StoredStatus::Open,
        capabilities: StoredCapabilities {
            ecash: true,
            lightning: false,
            onchain: false,
        },
        generation: Some(1),
        name: Some("Planted".to_owned()),
    };
    crate::db::write_federation(&sdk.inner().db, &id, &record)
        .await
        .expect("the row is written");
    sdk.inner().insert(Arc::new(FederationInner::new(
        id,
        Arc::downgrade(sdk.inner()),
        sdk.inner()
            .db
            .with_prefix(crate::db::federation_prefix(&id).to_vec()),
        record,
        std::collections::BTreeMap::new(),
        FederationStatus::Running,
        None,
    )));
}

/// Plants an attempt's operation record directly, without going through
/// `record_recovery_attempt`, so a test can set up any final state it wants.
async fn plant_attempt_record(
    federation: &FederationInner,
    id: UpstreamOperationId,
    final_state: Option<String>,
) {
    let db = federation.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(
        &OperationRecordKey(id),
        &OperationRecord {
            schema_version: crate::operation::READABLE_STATE_SCHEMA,
            kind: kinds::RECOVERY.to_owned(),
            module: String::new(),
            created_at: 0,
            details: "{}".to_owned(),
            phase: None,
            cancel_requested_at: None,
            final_state,
        },
    )
    .await;
    dbtx.commit_tx().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_status_of_an_unknown_id_is_federation_closed() {
    let sdk = detached_sdk().await;
    let id = FederationId::from_upstream(fedimint_core::config::FederationId::dummy());

    let err = sdk
        .recovery_status(&id)
        .await
        .expect_err("this instance holds no such federation");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_status_of_a_plainly_joined_federation_is_none() {
    let sdk = detached_sdk().await;
    let upstream = fedimint_core::config::FederationId::dummy();
    plant_open_federation(&sdk, upstream).await;

    let status = sdk
        .recovery_status(&FederationId::from_upstream(upstream))
        .await
        .expect("a plainly joined federation is readable");
    assert_eq!(status, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn recovery_status_reads_the_attempt_on_file() {
    let sdk = detached_sdk().await;
    let upstream = fedimint_core::config::FederationId::dummy();
    plant_open_federation(&sdk, upstream).await;
    let federation = sdk
        .inner()
        .federation_inner(&upstream)
        .expect("just planted");

    let attempt = UpstreamOperationId([9u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &upstream, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");
    plant_attempt_record(
        &federation,
        attempt,
        Some(
            wire::encode_state(&RecoveryState::Failed {
                reason: "guardian gone".to_owned(),
            })
            .expect("encode"),
        ),
    )
    .await;

    let status = sdk
        .recovery_status(&FederationId::from_upstream(upstream))
        .await
        .expect("the attempt's record reads back");
    assert_eq!(
        status,
        Some(RecoveryState::Failed {
            reason: "guardian gone".to_owned(),
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_recovery_refuses_a_plainly_joined_federation() {
    let sdk = detached_sdk().await;
    let upstream = fedimint_core::config::FederationId::dummy();
    plant_open_federation(&sdk, upstream).await;

    let err = sdk
        .resume_recovery(&FederationId::from_upstream(upstream))
        .await
        .expect_err("this federation was joined, not recovered");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn resume_recovery_of_a_completed_attempt_hands_back_done() {
    let sdk = detached_sdk().await;
    let upstream = fedimint_core::config::FederationId::dummy();
    plant_open_federation(&sdk, upstream).await;
    let federation = sdk
        .inner()
        .federation_inner(&upstream)
        .expect("just planted");

    let attempt = UpstreamOperationId([11u8; 32]);
    crate::db::write_recovery(&sdk.inner().db, &upstream, &RecoveryRecord { attempt })
        .await
        .expect("write the root record");
    plant_attempt_record(
        &federation,
        attempt,
        Some(wire::encode_state(&RecoveryState::Done).expect("encode")),
    )
    .await;

    let recovery = sdk
        .resume_recovery(&FederationId::from_upstream(upstream))
        .await
        .expect("a completed recovery is handed back rather than restarted");
    assert_eq!(
        recovery.progress.state().await.expect("state"),
        RecoveryState::Done
    );
}
