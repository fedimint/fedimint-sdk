//! The page walk behind `Federation::activity`: the index, the records, the rows.

use std::sync::Arc;

use fedimint_core::core::OperationId as UpstreamOperationId;
use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
use futures::StreamExt;

use super::rows::{Figures, Row};
use crate::db::{OperationIndexKey, OperationIndexKeyPrefix, OperationRecord, OperationRecordKey};
use crate::federation::FederationInner;
use crate::operation::{AnyOperation, Driver, ErasedDriver, Operation, OperationInner, driver_for};
use crate::{
    ActivityItem, ActivityPage, ActivityStatus, Cursor, Error, ErrorCode, FederationId,
    OperationId, OperationKind, OperationSupport, Result, Timestamp,
};

/// One page of a federation's activity, newest first.
///
/// # Errors
///
/// [`FederationClosed`](ErrorCode::FederationClosed), [`InvalidInput`](ErrorCode::InvalidInput)
/// for a zero `limit` or a cursor another federation issued, and
/// [`Storage`](ErrorCode::Storage).
pub(crate) async fn page(
    federation: &Arc<FederationInner>,
    cursor: Option<Cursor>,
    limit: u16,
) -> Result<ActivityPage> {
    federation.ensure_open()?;
    if limit == 0 {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            "limit must be at least 1",
        ));
    }
    if let Some(cursor) = &cursor {
        let issuer = FederationId::from_upstream(federation.id);
        if cursor.federation() != &issuer {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "this cursor was issued by another federation",
            ));
        }
    }
    // The boundary the walk skips past: everything at or before it belongs to a page already
    // served.
    let boundary = cursor
        .as_ref()
        .map(|cursor| (cursor.created_at(), cursor.id().upstream()));

    // An on-chain deposit can be without a record until the wallet's announcement of it is
    // read, and nothing reads one while no deposit subscription is open, so the walk below is
    // brought up to date first. A failure costs this page the deposits found since the last
    // pass, not the history it already has.
    if let Err(err) = crate::onchain::pick_up_deposits(federation).await {
        tracing::warn!(
            target: "fedimint_sdk",
            federation = %federation.id,
            error = %err,
            "could not record the on-chain deposits this federation's wallet found",
        );
    }

    let db = federation.db();
    let mut dbtx = db.begin_transaction_nc().await;
    let mut entries = dbtx
        .find_by_prefix_sorted_descending(&OperationIndexKeyPrefix)
        .await;
    let mut keys: Vec<OperationIndexKey> = Vec::new();
    while let Some((key, ())) = entries.next().await {
        if boundary.is_some_and(|boundary| (key.created_at, key.id) >= boundary) {
            continue;
        }
        keys.push(key);
        // One key beyond `limit`, if the walk gets that far, only says a next page exists; it
        // is never read as a row.
        if keys.len() == usize::from(limit) + 1 {
            break;
        }
    }
    drop(entries);
    drop(dbtx);

    let has_more = keys.len() > usize::from(limit);
    keys.truncate(usize::from(limit));

    let mut dbtx = db.begin_transaction_nc().await;
    let mut records = Vec::with_capacity(keys.len());
    for key in keys {
        match dbtx.get_value(&OperationRecordKey(key.id)).await {
            Some(record) => records.push((key.id, record)),
            // The index and its record are written together (`FederationInner::write_record`),
            // so this never happens; a missing row is a better failure than a panic.
            None => tracing::warn!(
                target: "fedimint_sdk",
                federation = %federation.id,
                operation = %key.id.fmt_full(),
                "an activity index entry has no record",
            ),
        }
    }
    drop(dbtx);

    // The rows of one page are built concurrently rather than one at a time: a row still in
    // flight costs its driver's current-state read, half a second on the lightning drivers, and
    // a page pays that once rather than once per row.
    let items = futures::future::join_all(
        records
            .iter()
            .map(|(id, record)| row(federation, *id, record.clone())),
    )
    .await
    .into_iter()
    .collect::<Result<Vec<_>>>()?;

    let next = has_more
        .then(|| records.last())
        .flatten()
        .map(|(id, record)| {
            Cursor::new(
                FederationId::from_upstream(federation.id),
                record.created_at,
                OperationId::from_upstream(*id),
            )
        });

    Ok(ActivityPage { items, next })
}

/// The row for one record, brought up to date if its ending is not recorded yet.
async fn row(
    federation: &Arc<FederationInner>,
    id: UpstreamOperationId,
    record: OperationRecord,
) -> Result<ActivityItem> {
    let inner = Arc::new(OperationInner {
        federation: federation.clone(),
        id,
        record,
    });
    let any = AnyOperation::from_record(inner.clone());
    let kind = any.kind();

    // `driver_for` names a driver for every kind but `Unknown` (see its doc), so this is `None`
    // only when the record itself is not observable: an unrecognised kind, or a state schema
    // newer than this build reads. Either way `unreadable` below is the fallback.
    let driver = (any.support() == OperationSupport::Observable)
        .then(|| driver_for(kind))
        .flatten();
    let Some(driver) = driver else {
        return Ok(unreadable(id, &inner.record, kind));
    };

    match driver {
        ErasedDriver::EcashSend(driver) => typed(inner, driver, kind).await,
        ErasedDriver::EcashReceive(driver) => typed(inner, driver, kind).await,
        ErasedDriver::LnSend(driver) => typed(inner, driver, kind).await,
        ErasedDriver::LnReceive(driver) => typed(inner, driver, kind).await,
        ErasedDriver::OnchainSend(driver) => typed(inner, driver, kind).await,
        ErasedDriver::OnchainReceive(driver) => typed(inner, driver, kind).await,
        ErasedDriver::Recovery(driver) => typed(inner, driver, kind).await,
        #[cfg(feature = "fedi-stability-pool")]
        ErasedDriver::MultispendDeposit(driver) => typed(inner, driver, kind).await,
        #[cfg(feature = "fedi-stability-pool")]
        ErasedDriver::MultispendTransfer(driver) => typed(inner, driver, kind).await,
        #[cfg(feature = "fedi-stability-pool")]
        ErasedDriver::MultispendSweep(driver) => typed(inner, driver, kind).await,
    }
}

/// The row for a record this build cannot observe as a typed state: an unrecognised kind, or a
/// state schema newer than this build reads.
fn unreadable(
    id: UpstreamOperationId,
    record: &OperationRecord,
    kind: OperationKind,
) -> ActivityItem {
    ActivityItem {
        operation_id: OperationId::from_upstream(id),
        kind,
        time: Timestamp::from_epoch_millis(record.created_at),
        amount: None,
        fee: None,
        direction: None,
        status: ActivityStatus::Unknown,
        is_final: record.final_state.is_some(),
    }
}

/// The row for one observable record, through the driver its kind registered.
async fn typed<S>(
    inner: Arc<OperationInner>,
    driver: Arc<dyn Driver<S>>,
    kind: OperationKind,
) -> Result<ActivityItem>
where
    S: Row,
{
    let (status, is_final) = match &inner.record.final_state {
        Some(encoded) => match driver.decode_state(encoded) {
            Ok(state) if state.is_final() => (state.bucket(), true),
            // Either the decode failed, or it produced a state that is not final, which is a
            // corrupt record either way: this build cannot say how it turned out, but the
            // record does say it is finished.
            _ => (ActivityStatus::Unknown, true),
        },
        None => match Operation::attach(inner.clone(), driver.clone())
            .state()
            .await
        {
            Ok(state) => (state.bucket(), state.is_final()),
            Err(err) if matches!(err.code, ErrorCode::FederationClosed | ErrorCode::Storage) => {
                return Err(err);
            }
            // An upstream state this build's driver cannot decode (such as a v1 send's success
            // that a fedimint client before 0.13.0 recorded, see `lightning/v1.rs`) must not
            // make the whole list unreadable, and it is not a
            // reading either: `Pending` would claim the operation is still running when all
            // that is known is that no ending was recorded. So the outcome is `Unknown` and
            // finality is what the record says, which in this branch is "not yet".
            Err(err) => {
                tracing::warn!(
                    target: "fedimint_sdk",
                    operation = %inner.id.fmt_full(),
                    error = %err,
                    "could not refresh this operation's current state",
                );
                (ActivityStatus::Unknown, false)
            }
        },
    };

    // A kind can complete its details as it ends (a sweep learns how much it moved), so a record
    // seen ending just now is read again for them.
    let details = if is_final && inner.record.final_state.is_none() {
        match inner.reload().await {
            Ok(record) => record.details,
            Err(_) => inner.record.details.clone(),
        }
    } else {
        inner.record.details.clone()
    };
    // A record whose details cannot be read still has a time, a kind and an outcome.
    let figures = S::figures(driver.as_ref(), &details).unwrap_or_else(|err| {
        tracing::warn!(
            target: "fedimint_sdk",
            operation = %inner.id.fmt_full(),
            error = %err,
            "could not read this operation's details",
        );
        Figures::NONE
    });

    // `Unknown` implies no figures, enforced here once rather than by every branch above
    // remembering to clear them.
    let figures = if status == ActivityStatus::Unknown {
        Figures::NONE
    } else {
        figures
    };

    Ok(ActivityItem {
        operation_id: OperationId::from_upstream(inner.id),
        kind,
        time: Timestamp::from_epoch_millis(inner.record.created_at),
        amount: figures.amount,
        fee: figures.fee,
        direction: figures.direction,
        status,
        is_final,
    })
}

#[cfg(test)]
mod tests;
