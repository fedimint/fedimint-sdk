use super::*;
use crate::db::{federation_namespace, in_memory_root};
use crate::onchain::deposit_fixtures::{a_walletv2_claim, txid};
use crate::operation::write_details_in;

fn operation(byte: u8) -> OperationId {
    OperationId([byte; 32])
}

/// A federation with one walletv2 deposit, claimed under `operation(1)` and announced
/// at the start of the event log, and the deposit's record.
async fn a_recorded_deposit() -> (Database, Arc<FederationInner>, OperationId) {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = operation(1);
    let paid = bitcoin::OutPoint {
        txid: txid(3),
        vout: 1,
    };
    a_walletv2_claim(&db, id, paid, 0).await;
    crate::onchain::pick_up_deposits(&federation)
        .await
        .expect("pick up");
    (db, federation, id)
}

async fn stored(db: &Database, id: OperationId) -> wire::OnchainReceiveDetailsWire {
    read_wire(db, id)
        .await
        .expect("reads")
        .expect("the deposit has its record")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_follows_the_claim_it_was_written_for() {
    let (db, _federation, id) = a_recorded_deposit().await;

    let found = wire_link(&stored(&db, id).await).expect("a deposit record follows a claim");
    assert_eq!(found.upstream, id);
    assert_eq!(found.txid.to_string(), txid(3).to_string());
    assert_eq!(found.gross, Sats::from_sats(100_000));
    // No search has been made for another claim, so one would start at the beginning.
    assert_eq!(found.cursor, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_on_to_a_later_claim_keeps_the_deposit_s_own_facts() {
    let (db, federation, id) = a_recorded_deposit().await;
    let before = stored(&db, id).await;
    let later = Link {
        upstream: operation(2),
        txid: before.txid.parse().expect("a txid"),
        gross: Sats::from_sats(100_000),
        cursor: 5,
    };

    link(&federation, id, &later).await.expect("link");

    let after = stored(&db, id).await;
    assert_eq!(
        after.upstream_operation_id,
        Some(operation(2).fmt_full().to_string())
    );
    assert_eq!(after.event_cursor, Some(5));
    assert_eq!(after.address, before.address);
    assert_eq!(after.txid, before.txid);
    assert_eq!(after.vout, before.vout);
    assert_eq!(after.gross_deposited_sats, before.gross_deposited_sats);
    assert_eq!(after.created_at, before.created_at);
    let found = wire_link(&after).expect("still follows");
    assert_eq!(found.upstream, operation(2));
    assert_eq!(found.cursor, 5);

    // Reading the first claim's announcement again does not move the record back.
    assert_eq!(adopt(&federation, id).await.expect("adopt"), Some(id));
    assert_eq!(stored(&db, id).await, after);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claimed_deposit_answers_from_its_record() {
    let (db, federation, id) = a_recorded_deposit().await;
    let mut details = stored(&db, id).await;
    details.fee_msats = Some(1_500);
    details.net_credit_msats = Some(99_998_500);
    write_details_in(
        &db,
        id,
        wire::encode_receive_wire(&details).expect("encode"),
    )
    .await
    .expect("write");

    // No client exists on a detached federation, so an answer proves none was asked.
    let state = current_receive(&federation, id).await.expect("a state");
    assert_eq!(
        state,
        OnchainReceiveState::Claimed {
            txid: txid(3).to_string().parse().expect("a txid"),
            gross_deposited: Sats::from_sats(100_000),
            net_credit: Amount::from_msats(99_998_500),
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unclaimed_deposit_needs_the_federation_running() {
    let (_db, federation, id) = a_recorded_deposit().await;
    let err = current_receive(&federation, id)
        .await
        .expect_err("the claim cannot be checked without a client");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

/// The search for a later claim of a deposit passes over the rejected claim itself and
/// over claims of other outputs, and says how far it got when it finds none.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_finds_the_next_claim_of_the_output_or_says_how_far_it_got() {
    let (db, _federation, rejected) = a_recorded_deposit().await;
    let paid = read_paid(&db, rejected).await.expect("the output");

    // Nothing but the rejected claim's own announcement, read or not.
    assert!(matches!(find_claim(&db, &paid, rejected, 0).await, Err(1)));
    assert!(matches!(find_claim(&db, &paid, rejected, 1).await, Err(1)));

    // A claim of another output of the same transaction is another deposit.
    let sibling = bitcoin::OutPoint {
        txid: txid(3),
        vout: 0,
    };
    a_walletv2_claim(&db, operation(2), sibling, 1).await;
    assert!(matches!(find_claim(&db, &paid, rejected, 1).await, Err(2)));

    // The module's next claim of the same output.
    let retried = operation(3);
    let same = bitcoin::OutPoint {
        txid: txid(3),
        vout: 1,
    };
    a_walletv2_claim(&db, retried, same, 2).await;
    for from in [0, 2] {
        let found = find_claim(&db, &paid, rejected, from)
            .await
            .expect("the later claim");
        assert_eq!(found.upstream, retried);
        assert_eq!(found.txid.to_string(), txid(3).to_string());
        assert_eq!(found.gross, Sats::from_sats(100_000));
        // Just past the later claim's announcement.
        assert_eq!(found.cursor, 3);
    }
    // And nothing after it.
    assert!(matches!(find_claim(&db, &paid, rejected, 3).await, Err(3)));
}

/// Two claims of one output can be in flight at once: a wallet that restarts while a
/// claim is pending can claim the output again, and the federation accepts only one of
/// the two. A record written for the later claim still finds the earlier one.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_finds_a_claim_announced_before_the_one_the_record_follows() {
    let db = federation_namespace(&in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let paid = bitcoin::OutPoint {
        txid: txid(3),
        vout: 1,
    };
    let (earlier, later) = (operation(1), operation(2));
    a_walletv2_claim(&db, earlier, paid, 0).await;
    a_walletv2_claim(&db, later, paid, 1).await;
    // Looked up before anything read the announcements, the later claim gets the
    // deposit's record, and the earlier one then joins it.
    assert!(federation.operation(later).await.expect("lookup").is_some());
    crate::onchain::pick_up_deposits(&federation)
        .await
        .expect("pick up");
    assert!(read_wire(&db, earlier).await.expect("reads").is_none());
    let followed = wire_link(&stored(&db, later).await).expect("follows a claim");
    assert_eq!(followed.upstream, later);

    let paid = read_paid(&db, later).await.expect("the output");
    let found = find_claim(&db, &paid, later, followed.cursor)
        .await
        .expect("the earlier claim");
    assert_eq!(found.upstream, earlier);
}

/// What a claim credited is written onto the record as it is stored at that moment, so
/// it keeps what the record learnt in the meantime.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_to_a_record_keeps_what_was_stored_in_the_meantime() {
    let (db, federation, id) = a_recorded_deposit().await;
    let before = stored(&db, id).await;
    let later = Link {
        upstream: operation(2),
        txid: txid(3).to_string().parse().expect("a txid"),
        gross: Sats::from_sats(100_000),
        cursor: 5,
    };
    link(&federation, id, &later).await.expect("link");

    let after = update_wire(&db, id, |details| {
        details.net_credit_msats = Some(99_998_500);
    })
    .await
    .expect("update")
    .expect("the deposit has its record");

    assert_eq!(after, stored(&db, id).await);
    assert_eq!(after.net_credit_msats, Some(99_998_500));
    assert_eq!(
        after.upstream_operation_id,
        Some(operation(2).fmt_full().to_string())
    );
    assert_eq!(after.event_cursor, Some(5));
    assert_eq!(after.txid, before.txid);
    // A record that is not there is not written.
    let missing = update_wire(&db, operation(9), |details| {
        details.event_cursor = Some(1);
    })
    .await
    .expect("update");
    assert_eq!(missing, None);
}

fn a_claim_of(outpoint: bitcoin::OutPoint) -> Paid {
    paid_by(&receive_meta(
        Some(upstream_address()),
        100_000,
        500,
        Some(outpoint),
    ))
    .expect("a claim of an output")
}

#[test]
fn a_record_names_the_output_it_was_written_for_and_no_other() {
    let outpoint = bitcoin::OutPoint {
        txid: a_bitcoin_txid(),
        vout: 3,
    };
    let details = details_of_a_claim(outpoint);

    assert!(names(&details, &a_claim_of(outpoint)));
    // Another output of the same transaction is another deposit, even to the same
    // address.
    let sibling = bitcoin::OutPoint {
        txid: outpoint.txid,
        vout: 4,
    };
    assert!(!names(&details, &a_claim_of(sibling)));
    let elsewhere = bitcoin::OutPoint {
        txid: bitcoin::Txid::from_byte_array([7; 32]),
        vout: 3,
    };
    assert!(!names(&details, &a_claim_of(elsewhere)));
    assert!(!names("not a record", &a_claim_of(outpoint)));

    // A record that names no output is of none.
    let recorded = wire::decode_receive_wire(&details).expect("decode");
    let without_an_index = wire::OnchainReceiveDetailsWire {
        vout: None,
        ..recorded.clone()
    };
    let without_a_transaction = wire::OnchainReceiveDetailsWire {
        txid: "not a transaction id".to_owned(),
        ..recorded
    };
    for unnamed in [without_an_index, without_a_transaction] {
        let unnamed = wire::encode_receive_wire(&unnamed).expect("encode");
        assert!(!names(&unnamed, &a_claim_of(outpoint)));
    }
}
