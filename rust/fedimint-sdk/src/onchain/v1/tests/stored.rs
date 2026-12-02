use super::*;
use crate::db::{federation_namespace, in_memory_root};
use crate::onchain::deposit_fixtures::{ADDRESS, txid};

/// Every state of a deposit reports the payment its record was written for.
#[tokio::test(flavor = "multi_thread")]
async fn a_deposit_reports_the_payment_on_its_record() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = OperationId([1; 32]);
    let details = serde_json::json!({
        "address": ADDRESS,
        "txid": txid(1).to_string(),
        "gross_deposited_sats": 70_000,
        "fee_msats": null,
        "fee_breakdown": null,
        "net_credit_msats": null,
        "created_at": 1_700_000_000_000u64,
    });
    federation
        .create_operation(
            id,
            kinds::ONCHAIN_RECEIVE,
            "wallet",
            &details,
            Arc::new(crate::onchain::OnchainReceiveDriver) as Arc<dyn Driver<OnchainReceiveState>>,
        )
        .await
        .expect("create");

    assert_eq!(
        payment_of(&db, id).await.expect("a payment"),
        Payment {
            txid: Txid::from_upstream(txid(1)),
            gross: Sats::from_sats(70_000),
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operation_without_a_record_has_no_payment_to_report() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let err = payment_of(&db, OperationId([2; 32]))
        .await
        .expect_err("no record, no payment");
    assert_eq!(err.code, ErrorCode::Internal);
}
