use fedimint_core::bitcoin;
use fedimint_core::core::OperationId;
use fedimint_eventlog::{Event as _, EventLogEntry, EventLogModule};
use fedimint_wallet_client::client_db::TweakIdx;
use fedimint_wallet_client::events::ReceivePaymentEvent;
use fedimint_wallet_client::{WalletOperationMeta, WalletOperationMetaVariant};

/// The log entry meta the module writes for the operation it allocates `address` under,
/// when asked for an address the way this crate asks.
pub(crate) fn allocation(address: &str) -> serde_json::Value {
    serde_json::to_value(WalletOperationMeta {
        variant: WalletOperationMetaVariant::Deposit {
            address: address.parse().expect("a valid address"),
            tweak_idx: Some(TweakIdx(0)),
            expires_at: None,
        },
        extra_meta: serde_json::Value::Null,
    })
    .expect("serialises")
}

/// The event the module logs when it starts claiming a payment of `sats`, made by `txid`,
/// to the address allocated under `operation`.
pub(crate) fn announcement(
    operation: OperationId,
    txid: bitcoin::Txid,
    sats: u64,
    ts_usecs: u64,
) -> EventLogEntry {
    let event = ReceivePaymentEvent {
        operation_id: operation,
        amount: fedimint_core::Amount::from_sats(sats),
        txid,
    };
    EventLogEntry {
        kind: ReceivePaymentEvent::KIND,
        module: Some(EventLogModule {
            kind: fedimint_wallet_common::KIND,
            id: 2,
        }),
        ts_usecs,
        payload: serde_json::to_vec(&event).expect("serialises"),
    }
}
