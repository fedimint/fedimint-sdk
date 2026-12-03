use fedimint_core::secp256k1::Keypair;
use stability_pool_common::Account;

use super::*;
use crate::fedi_stability_pool::multispend::account::{test_keypairs, test_keys};

fn federation() -> config::FederationId {
    config::FederationId::dummy()
}

fn account() -> MultispendAccount {
    let [a, b, c] = test_keys();
    MultispendAccount::derive(&Policy::new(vec![a, b, c], 2)).expect("a valid policy")
}

/// `signer`'s signature over the proposal of `request` by `proposer`, on `federation`.
fn signature_on(
    federation: config::FederationId,
    signer: &Keypair,
    proposer: MemberKey,
    request: &BtcTransferRequest,
) -> schnorr::Signature {
    let digest = Proposal::digest_of(federation, proposer, request);
    signer.sign_schnorr(Message::from_digest(digest.to_byte_array()))
}

/// The printed form of a proposal with `body`, signed with `signature`, whatever they are.
fn printed(body: ProposalBody, signature: schnorr::Signature) -> String {
    let mut encoded = vec![VERSION];
    encoded.extend(ProposalWire { body, signature }.consensus_encode_to_vec());
    fedimint_core::base32::encode_prefixed_bytes(PROPOSAL_PREFIX, &encoded)
}

#[test]
fn a_proposal_round_trips_through_its_printed_form() {
    let proposal = test_proposal(5_000);
    let printed = proposal.to_string();
    assert!(printed.starts_with("msproposal"), "{printed}");

    let parsed: Proposal = printed.parse().expect("parses");
    assert_eq!(parsed, proposal);
    assert_eq!(parsed.account_id(), account().id());
    assert_eq!(parsed.policy(), account().policy());
    assert_eq!(parsed.amount(), Amount::from_msats(5_000));
    assert_eq!(parsed.federation().inner(), federation());
    assert_eq!(parsed.proposer(), test_keys()[0]);
    assert_eq!(parsed.request(), &test_request(5_000));
    // Case does not matter, which is what lets a QR code carry it in alphanumeric mode.
    let shouted: Proposal = printed.to_uppercase().parse().expect("parses");
    assert_eq!(shouted, proposal);
}

#[test]
fn the_account_is_the_one_the_request_pays_out_of() {
    // The same members in another order, and the threshold the module's account has: the
    // account read off the request is the one the policy describes.
    let [a, b, c] = test_keys();
    let listed = MultispendAccount::derive(&Policy::new(vec![c, a, b], 2)).expect("valid");
    assert_eq!(test_proposal(5_000).account(), listed);
    let other = MultispendAccount::derive(&Policy::new(vec![a, b, c], 3)).expect("valid");
    assert_ne!(test_proposal(5_000).account_id(), other.id());
}

#[test]
fn a_proposal_is_only_made_by_the_member_who_signs_it() {
    let [a, b, _] = test_keypairs();
    let [key_a, ..] = test_keys();
    let request = test_request(5_000);

    // Signed by b in a's name.
    let err = Proposal::signed(
        federation(),
        key_a,
        request.clone(),
        signature_on(federation(), &b, key_a, &request),
    )
    .expect_err("not a's signature");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    // Signed by a, then altered.
    let err = Proposal::signed(
        federation(),
        key_a,
        test_request(6_000),
        signature_on(federation(), &a, key_a, &request),
    )
    .expect_err("a signed another amount");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    // Signed by a, then moved to another federation.
    let elsewhere = config::FederationId(sha256::Hash::hash(b"another federation"));
    let err = Proposal::signed(
        elsewhere,
        key_a,
        request.clone(),
        signature_on(federation(), &a, key_a, &request),
    )
    .expect_err("a signed for another federation");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    // The parse checks the same, on whatever arrives over the channel.
    let forged = printed(
        ProposalBody::new(federation(), key_a, &request),
        signature_on(federation(), &b, key_a, &request),
    );
    let err = forged.parse::<Proposal>().expect_err("not a's signature");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn a_proposal_is_only_made_by_a_member_of_the_account() {
    let outsider = Keypair::from_seckey_slice(SECP256K1, &[7; 32]).expect("a valid key");
    let key = MemberKey::from_upstream(outsider.public_key());
    let request = test_request(5_000);
    let err = Proposal::signed(
        federation(),
        key,
        request.clone(),
        signature_on(federation(), &outsider, key, &request),
    )
    .expect_err("not a member");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn a_request_that_is_no_payout_out_of_a_multispend_account_is_refused() {
    let [a, ..] = test_keypairs();
    let [key_a, ..] = test_keys();
    let from = account().module_account().expect("valid");
    let own = Account::single(key_a.upstream(), AccountType::BtcDepositor);
    let seeker = Account::single(key_a.upstream(), AccountType::Seeker);
    // Built as decoding builds them, without the constructor's checks.
    let raw = |from: &Account, to: &Account, msats: u64| {
        let mut bytes = Vec::new();
        7u64.consensus_encode(&mut bytes).expect("encodes");
        from.consensus_encode(&mut bytes).expect("encodes");
        fedimint_core::Amount::from_msats(msats)
            .consensus_encode(&mut bytes)
            .expect("encodes");
        to.id().consensus_encode(&mut bytes).expect("encodes");
        Vec::<u8>::new()
            .consensus_encode(&mut bytes)
            .expect("encodes");
        100u64.consensus_encode(&mut bytes).expect("encodes");
        BtcTransferRequest::consensus_decode_whole(&bytes, &ModuleDecoderRegistry::default())
            .expect("decodes")
    };
    // The encoding above is the request's own.
    assert_eq!(raw(&from, &own, 5_000), test_request(5_000));

    for request in [
        raw(&from, &from, 5_000),
        raw(&from, &own, 0),
        raw(&from, &seeker, 5_000),
    ] {
        let body = ProposalBody::new(federation(), key_a, &request);
        let signature = signature_on(federation(), &a, key_a, &request);
        let err = printed(body, signature)
            .parse::<Proposal>()
            .expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidInput, "{request:?}");
    }
}

#[test]
fn approvals_carry_over_to_the_same_proposal_signed_again() {
    let [a, b, _] = test_keypairs();
    let [key_a, key_b, _] = test_keys();
    let request = test_request(5_000);
    let digest = Proposal::digest_of(federation(), key_a, &request);
    let message = Message::from_digest(digest.to_byte_array());
    let signed_with = |aux| {
        Proposal::signed(
            federation(),
            key_a,
            request.clone(),
            SECP256K1.sign_schnorr_with_aux_rand(&message, &a, &aux),
        )
        .expect("a's own proposal")
    };
    let first = signed_with([1; 32]);
    let again = signed_with([2; 32]);
    assert_ne!(first.to_string(), again.to_string());

    let approval = Approval::new(first.digest(), key_b, sign_request(&b, first.request()));
    assert!(approval.approves(&again));
}

#[test]
fn an_approval_round_trips_and_knows_its_proposal() {
    let [a, ..] = test_keypairs();
    let [key_a, ..] = test_keys();
    let proposal = test_proposal(5_000);
    let approval = Approval::new(
        proposal.digest(),
        key_a,
        sign_request(&a, proposal.request()),
    );
    let parsed: Approval = approval.to_string().parse().expect("parses");
    assert_eq!(parsed, approval);
    assert_eq!(parsed.member(), key_a);
    assert_eq!(parsed.signature(), approval.signature());
    assert!(parsed.approves(&proposal));
    assert!(!parsed.approves(&test_proposal(6_000)));
}

#[test]
fn what_is_not_a_proposal_is_refused() {
    let printed = test_proposal(5_000).to_string();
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
fn another_version_of_the_encoding_is_refused_by_name() {
    for version in [1, VERSION + 1] {
        let mut encoded = test_proposal(5_000).encoded;
        encoded[0] = version;
        let printed = fedimint_core::base32::encode_prefixed_bytes(PROPOSAL_PREFIX, &encoded);
        let err = printed.parse::<Proposal>().expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(
            err.message.contains(&format!("version {version}")),
            "{}",
            err.message
        );
    }
}

#[test]
fn execution_needs_threshold_many_distinct_members_of_the_account() {
    let [pair_a, pair_b, _] = test_keypairs();
    let [a, b, _] = test_keys();
    let proposal = test_proposal(5_000);
    let approval = |pair: &Keypair| {
        Approval::new(
            proposal.digest(),
            MemberKey::from_upstream(pair.public_key()),
            sign_request(pair, proposal.request()),
        )
    };

    let err = approvals_for(&proposal, &[approval(&pair_a), approval(&pair_a)])
        .expect_err("one member twice is one approval");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let kept = approvals_for(
        &proposal,
        &[approval(&pair_b), approval(&pair_a), approval(&pair_a)],
    )
    .expect("two members meet a threshold of two");
    assert_eq!(
        kept.iter().map(Approval::member).collect::<Vec<_>>(),
        vec![a, b]
    );
}

#[test]
fn execution_refuses_approvals_that_are_not_for_it() {
    let [pair_a, pair_b, _] = test_keypairs();
    let [a, b, _] = test_keys();
    let proposal = test_proposal(5_000);
    let signature = |pair: &Keypair| sign_request(pair, proposal.request());

    let elsewhere = Approval::new(
        sha256::Hash::hash(b"another proposal"),
        a,
        signature(&pair_a),
    );
    let err = approvals_for(
        &proposal,
        &[
            elsewhere,
            Approval::new(proposal.digest(), b, signature(&pair_b)),
        ],
    )
    .expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);

    let outsider = Keypair::from_seckey_slice(SECP256K1, &[7; 32]).expect("a valid key");
    let err = approvals_for(
        &proposal,
        &[
            Approval::new(
                proposal.digest(),
                MemberKey::from_upstream(outsider.public_key()),
                signature(&outsider),
            ),
            Approval::new(proposal.digest(), a, signature(&pair_a)),
        ],
    )
    .expect_err("refused");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn approvals_are_filed_under_the_modules_key_order() {
    // The members as a policy lists them need not be the module's order; each signature has
    // to land under its key's index there, or the federation would refuse the payout.
    let [pair_a, pair_b, pair_c] = test_keypairs();
    let proposal = test_proposal(5_000);
    let approval = |pair: &Keypair| {
        Approval::new(
            proposal.digest(),
            MemberKey::from_upstream(pair.public_key()),
            sign_request(pair, proposal.request()),
        )
    };
    for approvals in [
        vec![approval(&pair_c), approval(&pair_b)],
        vec![approval(&pair_a), approval(&pair_c)],
    ] {
        let signed = signed_request(&proposal, &approvals).expect("the approvals verify");
        signed
            .validate_signatures()
            .expect("as the module checks them");
        assert_eq!(signed.signatures().len(), 2);
    }
}
