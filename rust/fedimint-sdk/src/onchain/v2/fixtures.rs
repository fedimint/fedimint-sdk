use fedimint_core::core::OperationId;
use fedimint_core::{BitcoinHash as _, bitcoin};
use fedimint_eventlog::{Event as _, EventLogEntry, EventLogModule};
use fedimint_walletv2_client::events::ReceivePaymentEvent;
use fedimint_walletv2_client::{ReceiveMeta, WalletOperationMeta};
use fedimint_walletv2_common::KIND;

/// What every claim in these fixtures pays the federation's wallet to be made.
const CLAIM_FEE: bitcoin::Amount = bitcoin::Amount::from_sat(500);

/// The log entry meta the module writes for a claim of `outpoint`, which paid `sats` to
/// `address`.
pub(crate) fn claim(address: &str, sats: u64, outpoint: bitcoin::OutPoint) -> serde_json::Value {
    let change =
        fedimint_core::OutPointRange::new_single(fedimint_core::TransactionId::all_zeros(), 0)
            .expect("a range");
    serde_json::to_value(WalletOperationMeta::Receive(ReceiveMeta {
        change_outpoint_range: change,
        value: bitcoin::Amount::from_sat(sats),
        fee: CLAIM_FEE,
        address: Some(address.parse().expect("a valid address")),
        outpoint: Some(outpoint),
    }))
    .expect("serialises")
}

/// The event the module logs when it makes that claim under `operation`.
pub(crate) fn announcement(
    operation: OperationId,
    address: &str,
    sats: u64,
    outpoint: bitcoin::OutPoint,
) -> EventLogEntry {
    let event = ReceivePaymentEvent {
        operation_id: operation,
        value: bitcoin::Amount::from_sat(sats),
        fee: CLAIM_FEE,
        address: address.parse().expect("a valid address"),
        outpoint: Some(outpoint),
    };
    EventLogEntry {
        kind: ReceivePaymentEvent::KIND,
        module: Some(EventLogModule { kind: KIND, id: 2 }),
        ts_usecs: 1_700_000_000_000_000,
        payload: serde_json::to_vec(&event).expect("serialises"),
    }
}
