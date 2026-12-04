use fedimint_core::bitcoin::hashes::sha256;
use fedimint_core::config;

use super::*;
use crate::db::{federation_namespace, in_memory_root};
use crate::fedi_stability_pool::multispend::account::{test_keypairs, test_keys};
use crate::fedi_stability_pool::multispend::proposal::{test_proposal, test_proposal_on};

/// The facade over a federation with no client, open or closed.
fn multispend(open: bool) -> Multispend {
    let federation =
        FederationInner::detached(federation_namespace(&in_memory_root(), [1u8; 32]), open);
    Multispend::new(federation)
}

fn account() -> MultispendAccount {
    let [a, b, c] = test_keys();
    MultispendAccount::derive(&Policy::new(vec![a, b, c], 2)).expect("a valid policy")
}

/// `pair`'s approval of `proposal`, signed as the module checks it.
fn approval(pair: &fedimint_core::secp256k1::Keypair, proposal: &Proposal) -> Approval {
    Approval::new(
        proposal.digest(),
        MemberKey::from_upstream(pair.public_key()),
        proposal::sign_request(pair, proposal.request()),
    )
}

#[test]
fn deposits_wait_for_the_version_that_pays_them_out() {
    // 2.1 takes deposits into a multispend account but cannot pay out of one.
    let err = check_version(
        ModuleConsensusVersion::new(2, 1),
        DEPOSIT_VERSION,
        "deposits",
    )
    .expect_err("refused at 2.1");
    assert_eq!(err.code, ErrorCode::NotSupported);
    let err = check_version(
        ModuleConsensusVersion::new(2, 0),
        DEPOSIT_VERSION,
        "deposits",
    )
    .expect_err("refused before 2.1");
    assert_eq!(err.code, ErrorCode::NotSupported);
    for taken in [
        ModuleConsensusVersion::new(2, 2),
        ModuleConsensusVersion::new(2, 3),
        ModuleConsensusVersion::new(3, 0),
    ] {
        check_version(taken, DEPOSIT_VERSION, "deposits").expect("taken from 2.2");
    }
    // The same gate as a payout's, so no federation takes a deposit it cannot pay out.
    assert_eq!(DEPOSIT_VERSION, BTC_TRANSFER_CONSENSUS_VERSION);
}

#[test]
fn the_module_kind_is_the_stability_pools() {
    assert_eq!(MODULE_KIND, stability_pool_common::KIND.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_deposited_or_proposed_for_nothing() {
    let multispend = multispend(true);
    let account = account();

    let err = multispend
        .deposit(&account, Amount::from_msats(0))
        .await
        .expect_err("a zero deposit");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let err = multispend
        .propose("group", &account, Amount::from_msats(0))
        .await
        .expect_err("a zero payout");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_needs_a_name() {
    let multispend = multispend(true);
    let account = account();

    let err = multispend.member_key("").await.expect_err("no name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = multispend
        .propose("", &account, Amount::from_msats(1_000))
        .await
        .expect_err("no name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = multispend
        .approve("", &test_proposal(5_000))
        .await
        .expect_err("no name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_short_of_approvals_or_with_a_forged_one_is_refused_up_front() {
    let multispend = multispend(true);
    let [a, b, c] = test_keypairs();
    let ours = test_proposal(5_000);

    let err = multispend
        .execute(&ours, &[approval(&a, &ours)])
        .await
        .expect_err("one approval of the two needed");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    // b's approval, signed by c: a member and a proposal that match, and a signature that
    // does not. Refused before the closed-off federation is asked anything.
    let forged = Approval::new(
        ours.digest(),
        MemberKey::from_upstream(b.public_key()),
        proposal::sign_request(&c, ours.request()),
    );
    let err = multispend
        .execute(&ours, &[approval(&a, &ours), forged])
        .await
        .expect_err("b did not sign it");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("do not sign"), "{}", err.message);

    // b's signature over another payout.
    let other = test_proposal(6_000);
    let elsewhere = Approval::new(
        ours.digest(),
        MemberKey::from_upstream(b.public_key()),
        proposal::sign_request(&b, other.request()),
    );
    let err = multispend
        .execute(&ours, &[approval(&a, &ours), elsewhere])
        .await
        .expect_err("b signed another payout");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_made_on_another_federation_is_refused_up_front() {
    let multispend = multispend(true);
    let [a, b, _] = test_keypairs();
    let elsewhere = test_proposal_on(
        config::FederationId(sha256::Hash::hash(b"another federation")),
        5_000,
    );

    let err = multispend
        .approve("group", &elsewhere)
        .await
        .expect_err("made on another federation");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = multispend
        .execute(
            &elsewhere,
            &[approval(&a, &elsewhere), approval(&b, &elsewhere)],
        )
        .await
        .expect_err("made on another federation");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovering_federation_moves_no_money() {
    let multispend = multispend(true);
    multispend
        .inner
        .federation
        .set_status(crate::FederationStatus::Recovering);
    let [a, b, _] = test_keypairs();
    let ours = test_proposal(5_000);

    let err = multispend
        .execute(&ours, &[approval(&a, &ours), approval(&b, &ours)])
        .await
        .expect_err("recovering");
    assert_eq!(err.code, ErrorCode::Recovering);
    let err = multispend
        .deposit(&account(), Amount::from_msats(1_000))
        .await
        .expect_err("recovering");
    assert_eq!(err.code, ErrorCode::Recovering);
    let err = multispend.sweep().await.expect_err("recovering");
    assert_eq!(err.code, ErrorCode::Recovering);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_federation_that_is_not_running_answers_closed() {
    let multispend = multispend(false);
    let [a, b, c] = test_keys();
    let account = multispend
        .account(&Policy::new(vec![a, b, c], 2))
        .expect("a valid policy, read without the federation");

    let err = multispend.member_key("group").await.expect_err("no client");
    assert_eq!(err.code, ErrorCode::FederationClosed);
    let err = multispend
        .deposit(&account, Amount::from_msats(1_000))
        .await
        .expect_err("no client");
    assert_eq!(err.code, ErrorCode::FederationClosed);
    let err = multispend.sweep().await.expect_err("no client");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}
