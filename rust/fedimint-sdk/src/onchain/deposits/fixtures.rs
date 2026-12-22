use fedimint_client::oplog::OperationLog;
use fedimint_core::bitcoin;
use fedimint_core::core::OperationId;
use fedimint_core::db::{Database, IDatabaseTransactionOpsCoreTyped as _};
use fedimint_eventlog::{EventLogEntry, EventLogId};

#[cfg(feature = "v1-modules")]
use super::v1;
use super::v2;

/// A real regtest address, taken from `bitcoin`'s own test suite.
pub(crate) const ADDRESS: &str = "bcrt1q2nfxmhd4n3c8834pj72xagvyr9gl57n5r94fsl";

/// When the announcements these fixtures write were logged, in microseconds since the Unix
/// epoch.
#[cfg(feature = "v1-modules")]
pub(crate) const LOGGED_AT: u64 = 1_700_000_000_000_000;

pub(crate) fn txid(byte: u8) -> bitcoin::Txid {
    format!("{byte:02x}")
        .repeat(32)
        .parse()
        .expect("a well-formed transaction id")
}

/// Writes an operation log entry the way the client itself does.
pub(crate) async fn write_log_entry(
    db: &Database,
    id: OperationId,
    module: &str,
    meta: serde_json::Value,
) {
    let mut dbtx = db.begin_transaction().await;
    OperationLog::new(db.clone())
        .add_operation_log_entry_dbtx(&mut dbtx.to_ref_nc(), id, module, meta)
        .await;
    dbtx.commit_tx().await;
}

/// Puts `entry` at `position` of the event log, where the client's own ordering task would
/// have put it.
pub(crate) async fn log(db: &Database, position: u64, entry: EventLogEntry) {
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_new_entry(&EventLogId::LOG_START.saturating_add(position), &entry)
        .await;
    dbtx.commit_tx().await;
}

/// Hands a v1 address out under `id` and announces a payment of 70 000 sat to it, made by
/// `paid_by`, at `position` of the event log.
#[cfg(feature = "v1-modules")]
pub(crate) async fn a_paid_v1_address(
    db: &Database,
    id: OperationId,
    paid_by: bitcoin::Txid,
    position: u64,
) {
    write_log_entry(db, id, "wallet", v1::fixtures::allocation(ADDRESS)).await;
    log(
        db,
        position,
        v1::fixtures::announcement(id, paid_by, 70_000, LOGGED_AT),
    )
    .await;
}

/// Logs a walletv2 claim of `paid`, an output worth 100 000 sat, under `id`, and announces
/// it at `position` of the event log.
pub(crate) async fn a_walletv2_claim(
    db: &Database,
    id: OperationId,
    paid: bitcoin::OutPoint,
    position: u64,
) {
    write_log_entry(
        db,
        id,
        "walletv2",
        v2::fixtures::claim(ADDRESS, 100_000, paid),
    )
    .await;
    log(
        db,
        position,
        v2::fixtures::announcement(id, ADDRESS, 100_000, paid),
    )
    .await;
}
