use fedimint_core::core::OperationId;
use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;
use futures::StreamExt;

use super::*;

fn a_record(created_at: u64) -> OperationRecord {
    OperationRecord {
        schema_version: 1,
        kind: "ecash_send".to_owned(),
        module: "mint".to_owned(),
        created_at,
        details: r#"{"artifact":"the notes"}"#.to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_round_trips_through_the_database() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let id = OperationId([7u8; 32]);
    let record = a_record(1_700_000_000_000);

    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &record).await;
    dbtx.commit_tx().await;

    let mut dbtx = db.begin_transaction_nc().await;
    assert_eq!(
        dbtx.get_value(&OperationRecordKey(id)).await.as_ref(),
        Some(&record)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_optional_field_round_trips_once_it_is_filled_in() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let id = OperationId([8u8; 32]);
    let filled = OperationRecord {
        phase: Some(2),
        cancel_requested_at: Some(1_700_000_000_001),
        final_state: Some(r#""Done""#.to_owned()),
        ..a_record(1_700_000_000_000)
    };

    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &filled).await;
    dbtx.commit_tx().await;

    let mut dbtx = db.begin_transaction_nc().await;
    assert_eq!(
        dbtx.get_value(&OperationRecordKey(id)).await.as_ref(),
        Some(&filled)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_index_reads_back_newest_first() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let older = (1_700_000_000_000u64, OperationId([1u8; 32]));
    let newer = (1_700_000_000_001u64, OperationId([2u8; 32]));

    let mut dbtx = db.begin_transaction().await;
    for (created_at, id) in [older, newer] {
        dbtx.insert_entry(&OperationIndexKey { created_at, id }, &())
            .await;
    }
    dbtx.commit_tx().await;

    let mut dbtx = db.begin_transaction_nc().await;
    let seen: Vec<_> = dbtx
        .find_by_prefix_sorted_descending(&OperationIndexKeyPrefix)
        .await
        .map(|(key, ())| (key.created_at, key.id))
        .collect()
        .await;
    // A `u64` encodes as a `BigSize` varint whose byte order matches its numeric order
    // (`fedimint-core/src/encoding/mod.rs:541`), so the byte order the database sorts
    // on is the numeric order T11's pagination needs.
    assert_eq!(seen, vec![newer, older]);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_federations_do_not_see_each_others_records() {
    let root = in_memory_root();
    let one = federation_namespace(&root, [1u8; 32]);
    let other = federation_namespace(&root, [2u8; 32]);
    let id = OperationId([7u8; 32]);

    let mut dbtx = one.begin_transaction().await;
    dbtx.insert_entry(&OperationRecordKey(id), &a_record(1))
        .await;
    dbtx.commit_tx().await;

    let mut dbtx = other.begin_transaction_nc().await;
    assert_eq!(dbtx.get_value(&OperationRecordKey(id)).await, None);
}

#[test]
fn the_prefixes_sit_in_the_range_upstream_reserves_for_embedders() {
    // `fedimint-client/src/db.rs:75-90`: `UserData = 0xb0` and
    // `ExternalReservedStart = 0xb1 ..= ExternalReservedEnd = 0xcf`.
    assert_eq!(FederationDbPrefix::OperationRecord as u8, 0xb0);
    assert_eq!(FederationDbPrefix::OperationIndex as u8, 0xb1);
    assert_eq!(FederationDbPrefix::DepositCursor as u8, 0xb2);
}

#[test]
fn the_clock_reports_milliseconds_since_the_epoch() {
    // Sanity, not a wall-clock assertion: anything after 2020 and before 2100.
    let now = now_millis();
    assert!(now > 1_577_836_800_000);
    assert!(now < 4_102_444_800_000);
}
