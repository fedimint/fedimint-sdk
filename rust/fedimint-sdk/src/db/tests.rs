use fedimint_core::PeerId;
// `sha256::Hash::from_byte_array` is a trait method, so the trait has to be in scope.
use fedimint_core::bitcoin::hashes::Hash;
use fedimint_core::config::FederationId;
use fedimint_core::db::Database;
use fedimint_core::module::registry::ModuleDecoderRegistry;
use fedimint_core::util::SafeUrl;

use super::*;

fn db() -> Database {
    in_memory_root()
}

fn invite(id: FederationId) -> fedimint_core::invite_code::InviteCode {
    fedimint_core::invite_code::InviteCode::new(
        SafeUrl::parse("wss://guardian.example:5000").expect("a valid url"),
        PeerId::from(0),
        id,
        None,
    )
}

fn record(id: FederationId) -> FederationRecord {
    FederationRecord {
        invite: invite(id),
        network: StoredNetwork::Regtest,
        status: StoredStatus::Open,
        capabilities: StoredCapabilities {
            ecash: true,
            lightning: true,
            onchain: false,
        },
        generation: Some(1),
        name: Some("Test Federation".to_owned()),
    }
}

#[test]
fn the_stored_enums_round_trip_through_their_one_byte_tag() {
    // Their codecs are hand-written rather than derived, so nothing but this
    // test stands between a mistyped tag and a store that decodes as the
    // wrong federation state.
    let modules = ModuleDecoderRegistry::default();
    for status in [
        StoredStatus::Joining,
        StoredStatus::Open,
        StoredStatus::Closed,
        StoredStatus::Forgetting,
    ] {
        let bytes = status.consensus_encode_to_vec();
        assert_eq!(bytes.len(), 1, "one byte per variant");
        assert_eq!(
            StoredStatus::consensus_decode_whole(&bytes, &modules).expect("a known tag"),
            status
        );
    }
    for network in [
        StoredNetwork::Bitcoin,
        StoredNetwork::Testnet,
        StoredNetwork::Testnet4,
        StoredNetwork::Signet,
        StoredNetwork::Regtest,
    ] {
        let bytes = network.consensus_encode_to_vec();
        assert_eq!(bytes.len(), 1, "one byte per variant");
        assert_eq!(
            StoredNetwork::consensus_decode_whole(&bytes, &modules).expect("a known tag"),
            network
        );
    }
}

#[test]
fn a_stored_enum_tag_this_build_does_not_know_fails_to_decode() {
    // A row written by a newer build must surface as `ErrorCode::StorageCorrupt`, not
    // as a silently wrong variant.
    let modules = ModuleDecoderRegistry::default();
    assert!(StoredStatus::consensus_decode_whole(&[4], &modules).is_err());
    assert!(StoredNetwork::consensus_decode_whole(&[5], &modules).is_err());
}

#[test]
fn a_federation_namespace_never_starts_inside_another_one() {
    // The prefixes are concatenated without a length, so the only thing that
    // keeps two federations apart is that every prefix is the same width and
    // no prefix is a prefix of another.
    let a = federation_prefix(&FederationId::dummy());
    let b = federation_prefix(&fedimint_core::config::FederationId(
        fedimint_core::bitcoin::hashes::sha256::Hash::from_byte_array([7; 32]),
    ));
    assert_eq!(a.len(), b.len());
    assert_ne!(a, b);
    assert_ne!(a[0], sdk_prefix()[0]);
    assert_eq!(a[0], FEDERATION_NAMESPACE_TAG);
    assert_eq!(sdk_prefix()[0], SDK_NAMESPACE_TAG);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_seed_round_trips_through_its_own_namespace() {
    let db = db();
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut dbtx = sdk_db.begin_transaction().await;
    write(
        &mut dbtx,
        &SeedKey,
        &SeedRecord {
            phrase: "abandon abandon about".to_owned(),
        },
    )
    .await
    .expect("the write succeeds");
    commit(dbtx).await.expect("the commit succeeds");

    let mut dbtx = sdk_db.begin_transaction_nc().await;
    let found = read(&mut dbtx, &SeedKey).await.expect("the read succeeds");
    assert_eq!(
        found.map(|record| record.phrase).as_deref(),
        Some("abandon abandon about")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_untouched_store_is_provably_empty_and_a_written_one_is_not() {
    // "No seed" must never be read as "fresh storage", so `build` needs a
    // proof that covers every byte the SDK could ever have written, not just
    // the seed key.
    let db = db();
    assert!(is_empty(&db).await.expect("the scan succeeds"));

    write_federation(&db, &FederationId::dummy(), &record(FederationId::dummy()))
        .await
        .expect("the write succeeds");
    assert!(!is_empty(&db).await.expect("the scan succeeds"));
}

#[test]
fn the_recovery_prefix_is_0x03() {
    assert_eq!(SdkDbPrefix::Recovery as u8, 0x03);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovery_record_round_trips() {
    let db = db();
    let id = FederationId::dummy();
    let recovery = RecoveryRecord {
        attempt: fedimint_core::core::OperationId([7u8; 32]),
    };

    write_recovery(&db, &id, &recovery)
        .await
        .expect("the write succeeds");
    assert_eq!(
        read_recovery(&db, &id).await.expect("the read succeeds"),
        Some(recovery)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovery_record_is_absent_until_written() {
    let db = db();
    let id = FederationId::dummy();
    assert_eq!(read_recovery(&db, &id).await.expect("read"), None);

    write_recovery(
        &db,
        &id,
        &RecoveryRecord {
            attempt: fedimint_core::core::OperationId([1u8; 32]),
        },
    )
    .await
    .expect("write");
    assert!(read_recovery(&db, &id).await.expect("read").is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_joining_row_and_the_recovery_record_land_together() {
    let db = db();
    let id = FederationId::dummy();
    let federation = FederationRecord {
        status: StoredStatus::Joining,
        ..record(id)
    };
    let recovery = RecoveryRecord {
        attempt: fedimint_core::core::OperationId([3u8; 32]),
    };

    write_joining_with_recovery(
        &db,
        &id,
        &federation,
        &recovery,
        std::collections::BTreeMap::new(),
    )
    .await
    .expect("the write succeeds");
    assert_eq!(
        read_federation(&db, &id).await.expect("read"),
        Some(federation.clone())
    );
    assert_eq!(read_recovery(&db, &id).await.expect("read"), Some(recovery));

    // Erasing the intent leaves the row that owns it alone; that row is removed
    // separately, by `remove_federation`.
    remove_recovery(&db, &id).await.expect("remove");
    assert_eq!(read_recovery(&db, &id).await.expect("read"), None);
    assert_eq!(
        read_federation(&db, &id).await.expect("read"),
        Some(federation)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn federation_records_round_trip_and_list() {
    let db = db();
    let id = FederationId::dummy();
    assert_eq!(read_federation(&db, &id).await.expect("read"), None);

    write_federation(&db, &id, &record(id))
        .await
        .expect("write");
    assert_eq!(
        read_federation(&db, &id).await.expect("read"),
        Some(record(id))
    );

    let listed = list_federations(&db).await.expect("list");
    assert_eq!(listed, vec![(id, record(id))]);

    remove_federation(&db, &id).await.expect("remove");
    assert_eq!(read_federation(&db, &id).await.expect("read"), None);
    assert!(list_federations(&db).await.expect("list").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn config_meta_records_round_trip_and_cleanup() {
    let db = db();
    let id = FederationId::dummy();

    let mut meta = BTreeMap::new();
    meta.insert("key1".to_owned(), "value1".to_owned());
    meta.insert("key2".to_owned(), "value2".to_owned());

    // write_federation_with_meta writes both keys
    write_federation_with_meta(&db, &id, &record(id), meta.clone())
        .await
        .expect("write with meta");

    let read_meta = read_config_meta(&db, &id).await.expect("read meta");
    assert_eq!(read_meta, meta);

    // Update meta
    meta.insert("key3".to_owned(), "value3".to_owned());
    write_config_meta(&db, &id, meta.clone())
        .await
        .expect("write meta");
    assert_eq!(read_config_meta(&db, &id).await.expect("read meta"), meta);

    // remove_federation removes both federation record and config meta
    remove_federation(&db, &id).await.expect("remove");

    let read_meta_after_remove = read_config_meta(&db, &id).await.expect("read meta");
    assert!(
        read_meta_after_remove.is_empty(),
        "Meta should be empty after removal"
    );
}

#[test]
fn a_federation_record_never_prints_its_invite_code() {
    // Upstream's `InviteCode` prints every part of itself, `api_secret`
    // included, and this record is reachable from the `Debug` of every handle
    // that holds it.
    let rendered = format!("{:?}", record(FederationId::dummy()));
    assert!(rendered.contains("invite: \"<redacted>\""), "{rendered}");
    assert!(!rendered.contains("guardian.example"), "{rendered}");
}

#[test]
fn an_operation_record_never_prints_its_payloads() {
    // `details` and `final_state` are opaque JSON that can carry bearer notes, and
    // this record is reachable from the `Debug` of every operation handle.
    let record = OperationRecord {
        schema_version: 1,
        kind: "ecash_send".to_owned(),
        module: "mint".to_owned(),
        created_at: 1_700_000_000_000,
        details: "{\"notes\":\"SENTINEL_NOTES\"}".to_owned(),
        phase: Some(2),
        cancel_requested_at: None,
        final_state: Some("{\"refund\":\"SENTINEL_FINAL\"}".to_owned()),
    };
    let rendered = format!("{record:?}");
    assert!(rendered.contains("details: \"<redacted>\""), "{rendered}");
    assert!(
        rendered.contains("final_state: Some(\"<redacted>\")"),
        "{rendered}"
    );
    assert!(!rendered.contains("SENTINEL"), "{rendered}");
    // The fields that are safe to print still are, so a log line stays useful.
    assert!(rendered.contains("kind: \"ecash_send\""), "{rendered}");
    assert!(rendered.contains("phase: Some(2)"), "{rendered}");
}

#[tokio::test(flavor = "multi_thread")]
async fn wiping_a_federation_leaves_every_other_key_alone() {
    // This is the erase primitive, so it has to be exactly as wide as one
    // federation: no wider, or a `forget_federation` would take the seed and
    // the other federations with it.
    let db = db();
    let id = FederationId::dummy();
    let other = fedimint_core::config::FederationId(
        fedimint_core::bitcoin::hashes::sha256::Hash::from_byte_array([9; 32]),
    );

    for federation in [id, other] {
        let fed_db = db.with_prefix(federation_prefix(&federation).to_vec());
        let mut dbtx = fed_db.begin_transaction().await;
        write(
            &mut dbtx,
            &SeedKey,
            &SeedRecord {
                phrase: "x".to_owned(),
            },
        )
        .await
        .expect("write");
        commit(dbtx).await.expect("commit");
    }
    write_federation(&db, &id, &record(id))
        .await
        .expect("write");

    wipe_federation(&db, &id).await.expect("wipe");

    let wiped = db.with_prefix(federation_prefix(&id).to_vec());
    let mut dbtx = wiped.begin_transaction_nc().await;
    assert_eq!(read(&mut dbtx, &SeedKey).await.expect("read"), None);
    drop(dbtx);

    let kept = db.with_prefix(federation_prefix(&other).to_vec());
    let mut dbtx = kept.begin_transaction_nc().await;
    assert!(read(&mut dbtx, &SeedKey).await.expect("read").is_some());
    drop(dbtx);

    // The registry entry is a separate record and survives the namespace wipe;
    // `forget_federation` removes it in its own step.
    assert_eq!(
        read_federation(&db, &id).await.expect("read"),
        Some(record(id))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn read_returns_storage_corrupt_on_undecodable_record() {
    let db = db();
    let id = FederationId::dummy();
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let key_bytes = DatabaseKeyPrefix::to_bytes(&FederationKey(id));
    let mut dbtx = sdk_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&key_bytes, &[0xff, 0xff])
        .await
        .expect("insert corrupt record");
    commit(dbtx).await.expect("commit");

    let mut dbtx = sdk_db.begin_transaction_nc().await;
    let err = read(&mut dbtx, &FederationKey(id))
        .await
        .expect_err("undecodable record must fail");
    assert_eq!(err.code, ErrorCode::StorageCorrupt);
}

#[tokio::test(flavor = "multi_thread")]
async fn list_federations_returns_storage_corrupt_on_undecodable_record() {
    let db = db();
    let id = FederationId::dummy();
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let key_bytes = DatabaseKeyPrefix::to_bytes(&FederationKey(id));
    let mut dbtx = sdk_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&key_bytes, &[0xff, 0xff])
        .await
        .expect("insert corrupt federation record");
    commit(dbtx).await.expect("commit");

    let err = list_federations(&db)
        .await
        .expect_err("undecodable federation record must fail");
    assert_eq!(err.code, ErrorCode::StorageCorrupt);
}

#[tokio::test(flavor = "multi_thread")]
async fn list_federations_returns_storage_corrupt_on_undecodable_key() {
    let db = db();
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let mut bad_key = DatabaseKeyPrefix::to_bytes(&FederationKeyPrefix);
    bad_key.extend_from_slice(&[0xaa, 0xbb]);
    let mut dbtx = sdk_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&bad_key, &[])
        .await
        .expect("insert corrupt federation key");
    commit(dbtx).await.expect("commit");

    let err = list_federations(&db)
        .await
        .expect_err("undecodable federation key must fail");
    assert_eq!(err.code, ErrorCode::StorageCorrupt);
}

#[tokio::test(flavor = "multi_thread")]
async fn read_config_meta_ignores_undecodable_record() {
    let db = db();
    let id = FederationId::dummy();
    let sdk_db = db.with_prefix(sdk_prefix().to_vec());
    let key_bytes = DatabaseKeyPrefix::to_bytes(&ConfigMetaKey(id));
    let mut dbtx = sdk_db.begin_transaction().await;
    dbtx.raw_insert_bytes(&key_bytes, &[0xff, 0xff])
        .await
        .expect("insert corrupt config meta");
    commit(dbtx).await.expect("commit");

    let meta = read_config_meta(&db, &id)
        .await
        .expect("corrupt cached config meta is ignored");
    assert!(meta.is_empty());
}
