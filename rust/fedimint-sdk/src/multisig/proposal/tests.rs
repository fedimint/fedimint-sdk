use fedimint_core::secp256k1::Keypair;

use super::*;
use crate::multisig::account::{test_keypairs, test_keys};
use crate::{Amount, MultisigDenomination};

const MODULE: &str = "multi_sig_stability_pool";

fn federation() -> config::FederationId {
    config::FederationId::dummy()
}

fn account() -> MultisigAccount {
    let [a, b, c] = test_keys();
    MultisigAccount::derive(&Policy::new(vec![a, b, c], 2, MultisigDenomination::Btc))
        .expect("a valid policy")
}

fn btc(msats: u64) -> MultisigAmount {
    MultisigAmount::Btc {
        amount: Amount::from_msats(msats),
    }
}

/// `signer`'s signature over the proposal by `proposer` of `msats` out of [`account`].
fn signature(signer: &Keypair, proposer: MemberKey, msats: u64) -> schnorr::Signature {
    let digest = Proposal::digest_of(
        federation(),
        MODULE,
        &account(),
        &btc(msats),
        proposer,
        &[1, 2, 3],
    );
    signer.sign_schnorr(Message::from_digest(digest.to_byte_array()))
}

/// The proposal `pair`'s member makes of `msats` out of [`account`].
fn proposal_by(pair: &Keypair, msats: u64) -> Proposal {
    let proposer = MemberKey::from_upstream(pair.public_key());
    Proposal::signed(
        federation(),
        MODULE.to_owned(),
        account(),
        btc(msats),
        proposer,
        vec![1, 2, 3],
        signature(pair, proposer, msats),
    )
    .expect("a member's own proposal")
}

fn proposal() -> Proposal {
    let [a, ..] = test_keypairs();
    proposal_by(&a, 5_000)
}

#[test]
fn a_proposal_round_trips_through_its_printed_form() {
    let proposal = proposal();
    let printed = proposal.to_string();
    assert!(printed.starts_with("msproposal"), "{printed}");

    let parsed: Proposal = printed.parse().expect("parses");
    assert_eq!(parsed, proposal);
    assert_eq!(parsed.account_id(), account().id());
    assert_eq!(parsed.federation().inner(), federation());
    assert_eq!(parsed.module(), MODULE);
    assert_eq!(parsed.proposer(), test_keys()[0]);
    // Case does not matter, which is what lets a QR code carry it in alphanumeric mode.
    let shouted: Proposal = printed.to_uppercase().parse().expect("parses");
    assert_eq!(shouted, proposal);
}

#[test]
fn a_proposal_is_only_made_by_the_member_who_signs_it() {
    let [a, b, _] = test_keypairs();
    let [key_a, ..] = test_keys();

    // Signed by b in a's name.
    let err = Proposal::signed(
        federation(),
        MODULE.to_owned(),
        account(),
        btc(5_000),
        key_a,
        vec![1, 2, 3],
        signature(&b, key_a, 5_000),
    )
    .expect_err("not a's signature");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    // Signed by a, then altered.
    let altered = Proposal::signed(
        federation(),
        MODULE.to_owned(),
        account(),
        btc(6_000),
        key_a,
        vec![1, 2, 3],
        signature(&a, key_a, 5_000),
    )
    .expect_err("a signed another amount");
    assert_eq!(altered.code, ErrorCode::InvalidInput);

    // Signed by a, then moved to another federation.
    let moved = Proposal::signed(
        config::FederationId(sha256::Hash::hash(b"another federation")),
        MODULE.to_owned(),
        account(),
        btc(5_000),
        key_a,
        vec![1, 2, 3],
        signature(&a, key_a, 5_000),
    )
    .expect_err("a signed for another federation");
    assert_eq!(moved.code, ErrorCode::InvalidInput);

    // The parse checks the same, on whatever arrives over the channel.
    let mut encoded = proposal().encoded;
    let ProposalWire { body, .. } =
        decode_wire::<ProposalWire>("proposal", &encoded).expect("its own encoding decodes");
    encoded.truncate(1);
    encoded.extend(
        ProposalWire {
            body,
            signature: signature(&b, key_a, 5_000),
        }
        .consensus_encode_to_vec(),
    );
    let printed = fedimint_core::base32::encode_prefixed_bytes(PROPOSAL_PREFIX, &encoded);
    let err = printed.parse::<Proposal>().expect_err("not a's signature");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn a_proposal_is_only_made_by_a_member_of_the_account() {
    let outsider = Keypair::from_seckey_slice(SECP256K1, &[7; 32]).expect("a valid key");
    let key = MemberKey::from_upstream(outsider.public_key());
    let err = Proposal::signed(
        federation(),
        MODULE.to_owned(),
        account(),
        btc(5_000),
        key,
        vec![1, 2, 3],
        signature(&outsider, key, 5_000),
    )
    .expect_err("not a member");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn approvals_carry_over_to_the_same_proposal_signed_again() {
    let [a, ..] = test_keypairs();
    let [key_a, key_b, _] = test_keys();
    let digest = Proposal::digest_of(
        federation(),
        MODULE,
        &account(),
        &btc(5_000),
        key_a,
        &[1, 2, 3],
    );
    let message = Message::from_digest(digest.to_byte_array());
    let signed_with = |aux| {
        Proposal::signed(
            federation(),
            MODULE.to_owned(),
            account(),
            btc(5_000),
            key_a,
            vec![1, 2, 3],
            SECP256K1.sign_schnorr_with_aux_rand(&message, &a, &aux),
        )
        .expect("a's own proposal")
    };
    let first = signed_with([1; 32]);
    let again = signed_with([2; 32]);
    assert_ne!(first.to_string(), again.to_string());

    let approval = Approval::new(first.digest(), key_b, vec![9]);
    assert!(approval.approves(&again));
}

#[test]
fn an_approval_round_trips_and_knows_its_proposal() {
    let [a, ..] = test_keypairs();
    let [key_a, ..] = test_keys();
    let proposal = proposal();
    let approval = Approval::new(proposal.digest(), key_a, vec![9; 64]);
    let parsed: Approval = approval.to_string().parse().expect("parses");
    assert_eq!(parsed, approval);
    assert_eq!(parsed.member(), key_a);
    assert!(parsed.approves(&proposal));
    assert!(!parsed.approves(&proposal_by(&a, 6_000)));
}

#[test]
fn what_is_not_a_proposal_is_refused() {
    let printed = proposal().to_string();
    let padded = format!("{printed}00");
    for bad in [
        "",
        "msproposal",
        "msapproval0000",
        &printed[..printed.len() - 4],
        padded.as_str(),
    ] {
        let err = bad.parse::<Proposal>().expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidInput, "{bad}");
    }
}

#[test]
fn a_newer_encoding_is_refused_by_name() {
    let mut encoded = proposal().encoded;
    encoded[0] = VERSION + 1;
    let printed = fedimint_core::base32::encode_prefixed_bytes(PROPOSAL_PREFIX, &encoded);
    let err = printed.parse::<Proposal>().expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("version 2"), "{}", err.message);
}

#[cfg(feature = "extension-api")]
#[test]
fn an_extension_builds_the_same_approvals_the_facade_does() {
    let [a, ..] = test_keys();
    let proposal = proposal();
    assert_eq!(
        Approval::from_parts(&proposal, a, vec![9]),
        Approval::new(proposal.digest(), a, vec![9])
    );
}

#[test]
fn execution_needs_threshold_many_distinct_members_of_the_account() {
    let [a, b, _] = test_keys();
    let proposal = proposal();
    let approval = |member| Approval::new(proposal.digest(), member, vec![]);

    let err = approvals_for(&proposal, &[approval(a), approval(a)])
        .expect_err("one member twice is one approval");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let kept = approvals_for(&proposal, &[approval(b), approval(a), approval(a)])
        .expect("two members meet a threshold of two");
    assert_eq!(
        kept.iter().map(Approval::member).collect::<Vec<_>>(),
        vec![a, b]
    );
}

#[test]
fn execution_refuses_approvals_that_are_not_for_it() {
    let [a, b, _] = test_keys();
    let proposal = proposal();

    let elsewhere = Approval::new(sha256::Hash::hash(b"another proposal"), a, vec![]);
    let err = approvals_for(
        &proposal,
        &[elsewhere, Approval::new(proposal.digest(), b, vec![])],
    )
    .expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let outsider: MemberKey = "02e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13"
        .parse()
        .expect("a valid key");
    let err = approvals_for(
        &proposal,
        &[
            Approval::new(proposal.digest(), outsider, vec![]),
            Approval::new(proposal.digest(), a, vec![]),
        ],
    )
    .expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}
