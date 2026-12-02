use fedimint_core::bitcoin::hashes::sha256;
use fedimint_core::config;

use super::*;
use crate::db::{federation_namespace, in_memory_root};
use crate::multisig::account::{test_keypairs, test_keys};

/// The facade over a federation with no client, open or closed.
fn multisig(open: bool) -> Multisig {
    let federation =
        FederationInner::detached(federation_namespace(&in_memory_root(), [1u8; 32]), open);
    Multisig::new(federation, Arc::new(UnreachableBackend))
}

fn policy(denomination: MultisigDenomination) -> Policy {
    let [a, b, c] = test_keys();
    Policy::new(vec![a, b, c], 2, denomination)
}

/// The first test member's proposal, made on the federation the tests' facade runs on, for
/// the backend of `module`.
fn proposal(module: &str, account: &MultisigAccount) -> Proposal {
    proposal_on(config::FederationId::dummy(), module, account)
}

/// The first test member's proposal of a small amount out of `account`, made on `federation`
/// for the backend of `module`.
fn proposal_on(
    federation: config::FederationId,
    module: &str,
    account: &MultisigAccount,
) -> Proposal {
    let [pair, ..] = test_keypairs();
    let proposer = MemberKey::from_upstream(pair.public_key());
    let amount = match account.denomination() {
        MultisigDenomination::Btc => MultisigAmount::Btc {
            amount: Amount::from_msats(1_000),
        },
        MultisigDenomination::Fiat => MultisigAmount::Fiat {
            minor_units: 100,
            currency: "USD".to_owned(),
        },
    };
    let digest = Proposal::digest_of(federation, module, account, &amount, proposer, &[]);
    let signature = pair.sign_schnorr(Message::from_digest(digest.to_byte_array()));
    Proposal::signed(
        federation,
        module.to_owned(),
        account.clone(),
        amount,
        proposer,
        Vec::new(),
        signature,
    )
    .expect("a member's own proposal")
}

#[test]
fn an_account_is_held_only_in_a_denomination_the_backend_holds() {
    let multisig = multisig(true);
    multisig
        .account(&policy(MultisigDenomination::Btc))
        .expect("bitcoin is held");
    let err = multisig
        .account(&policy(MultisigDenomination::Fiat))
        .expect_err("fiat is not");
    assert_eq!(err.code, ErrorCode::NotSupported);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_deposited_or_proposed_for_nothing_or_in_another_denomination() {
    let multisig = multisig(true);
    let account = multisig
        .account(&policy(MultisigDenomination::Btc))
        .expect("a valid policy");

    let err = multisig
        .deposit(&account, Amount::from_msats(0))
        .await
        .expect_err("a zero deposit");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let err = multisig
        .propose(
            "group",
            &account,
            MultisigAmount::Btc {
                amount: Amount::from_msats(0),
            },
        )
        .await
        .expect_err("a zero payout");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let err = multisig
        .propose(
            "group",
            &account,
            MultisigAmount::Fiat {
                minor_units: 100,
                currency: "USD".to_owned(),
            },
        )
        .await
        .expect_err("fiat out of a bitcoin account");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_group_needs_a_name() {
    let multisig = multisig(true);
    let account = multisig
        .account(&policy(MultisigDenomination::Btc))
        .expect("a valid policy");

    let err = multisig.member_key("").await.expect_err("no name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = multisig
        .propose(
            "",
            &account,
            MultisigAmount::Btc {
                amount: Amount::from_msats(1_000),
            },
        )
        .await
        .expect_err("no name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = multisig
        .approve("", &proposal(UnreachableBackend::MODULE, &account))
        .await
        .expect_err("no name");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_for_another_module_or_short_of_approvals_is_refused_up_front() {
    let multisig = multisig(true);
    let account = multisig
        .account(&policy(MultisigDenomination::Btc))
        .expect("a valid policy");

    let elsewhere = proposal("another_module", &account);
    let err = multisig
        .approve("group", &elsewhere)
        .await
        .expect_err("not this backend's");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = multisig
        .execute(&elsewhere, &[])
        .await
        .expect_err("not this backend's");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let [a, ..] = test_keys();
    let ours = proposal(UnreachableBackend::MODULE, &account);
    let one = Approval::new(ours.digest(), a, Vec::new());
    let err = multisig
        .execute(&ours, &[one])
        .await
        .expect_err("one approval of the two needed");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_made_on_another_federation_is_refused_up_front() {
    let multisig = multisig(true);
    let account = multisig
        .account(&policy(MultisigDenomination::Btc))
        .expect("a valid policy");
    let elsewhere = proposal_on(
        config::FederationId(sha256::Hash::hash(b"another federation")),
        UnreachableBackend::MODULE,
        &account,
    );

    let err = multisig
        .approve("group", &elsewhere)
        .await
        .expect_err("made on another federation");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = multisig
        .execute(&elsewhere, &[])
        .await
        .expect_err("made on another federation");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposal_in_a_denomination_the_backend_does_not_hold_is_refused_up_front() {
    let multisig = multisig(true);
    let fiat =
        MultisigAccount::derive(&policy(MultisigDenomination::Fiat)).expect("a valid policy");
    let proposal = proposal(UnreachableBackend::MODULE, &fiat);

    let err = multisig
        .approve("group", &proposal)
        .await
        .expect_err("fiat is not held");
    assert_eq!(err.code, ErrorCode::NotSupported);
    let err = multisig
        .execute(&proposal, &[])
        .await
        .expect_err("fiat is not held");
    assert_eq!(err.code, ErrorCode::NotSupported);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recovering_federation_moves_no_money() {
    let multisig = multisig(true);
    multisig
        .inner
        .federation
        .set_status(crate::FederationStatus::Recovering);
    let account = multisig
        .account(&policy(MultisigDenomination::Btc))
        .expect("a valid policy");
    let [a, b, _] = test_keys();
    let ours = proposal(UnreachableBackend::MODULE, &account);
    let approvals = [
        Approval::new(ours.digest(), a, Vec::new()),
        Approval::new(ours.digest(), b, Vec::new()),
    ];

    let err = multisig
        .execute(&ours, &approvals)
        .await
        .expect_err("recovering");
    assert_eq!(err.code, ErrorCode::Recovering);
    let err = multisig
        .deposit(&account, Amount::from_msats(1_000))
        .await
        .expect_err("recovering");
    assert_eq!(err.code, ErrorCode::Recovering);
    let err = multisig.sweep().await.expect_err("recovering");
    assert_eq!(err.code, ErrorCode::Recovering);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_federation_that_is_not_running_answers_closed() {
    let multisig = multisig(false);
    let account = multisig
        .account(&policy(MultisigDenomination::Btc))
        .expect("a valid policy, read without the federation");

    let err = multisig.member_key("group").await.expect_err("no client");
    assert_eq!(err.code, ErrorCode::FederationClosed);
    let err = multisig
        .deposit(&account, Amount::from_msats(1_000))
        .await
        .expect_err("no client");
    assert_eq!(err.code, ErrorCode::FederationClosed);
    let err = multisig.sweep().await.expect_err("no client");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}
