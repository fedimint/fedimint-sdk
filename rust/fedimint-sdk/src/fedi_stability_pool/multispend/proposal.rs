//! Paying out of a multispend account: proposals, approvals, and what an execution checks before
//! the federation sees it.

use std::collections::BTreeMap;

use fedimint_core::bitcoin::hashes::{Hash, HashEngine, sha256};
use fedimint_core::config;
use fedimint_core::encoding::{Decodable, Encodable};
use fedimint_core::module::registry::ModuleDecoderRegistry;
use fedimint_core::secp256k1::{Keypair, Message, PublicKey, SECP256K1, schnorr};
use stability_pool_common::{
    AccountType, BtcTransferRequest, SignedBtcTransferRequest, TransferRequestId,
};

use crate::{
    Amount, Error, ErrorCode, FederationId, MemberKey, MultispendAccount, MultispendAccountId,
    Policy, Result,
};

/// What a printed proposal starts with.
const PROPOSAL_PREFIX: &str = "msproposal";
/// What a printed approval starts with.
const APPROVAL_PREFIX: &str = "msapproval";
/// What a proposal's digest starts with, so that the signature over it is good for nothing else.
const PROPOSAL_DOMAIN: &[u8] = b"fedimint-sdk multispend proposal";
/// The encoding version this build writes, and the only one it reads.
///
/// The first byte of every encoded proposal and approval. Proposals and approvals travel between
/// members whose applications may run different versions of this crate, so a version this build
/// does not know is refused with a message that says so, rather than misread. Version 1 carried
/// a module kind and opaque payloads in their place, and an amount and a policy that the payout
/// request now says itself.
const VERSION: u8 = 2;
/// A payment out of a multispend account, waiting for its members' approvals.
///
/// Made by [`Multispend::propose`](crate::Multispend::propose), which pays the proposing member, and
/// handed to the other members over whatever channel the application has: its own server, a chat,
/// a QR code. Each member who agrees answers with an [`Approval`] from
/// [`Multispend::approve`](crate::Multispend::approve), and once the account's threshold is met anyone
/// holding the proposal and the approvals executes it with
/// [`Multispend::execute`](crate::Multispend::execute).
///
/// Nothing here is trusted on its word: the channel can be anyone's. The member who made a
/// proposal signs it, and the payment goes to that member, its [`proposer`](Proposal::proposer).
/// The parse checks that signature, so a proposal cannot be passed off under another member's
/// name, or altered. It names the federation it pays out on, and is refused on any other. Every
/// approval is a signature the federation checks against the account's policy, so a forged
/// approval cannot move money either.
///
/// It round-trips through [`Display`](core::fmt::Display) and [`FromStr`](core::str::FromStr), as
/// `msproposal` followed by lowercase base32. The parse checks the structure, that the policy
/// describes an account, and that one of its members signed the proposal, not the approvals it
/// will collect.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct Proposal {
    /// The encoding, version byte first: what `Display` prints.
    encoded: Vec<u8>,
    /// What the proposer signed, and what an approval names the proposal it approves by. It
    /// covers everything but the signature, so signing the same proposal again changes nothing an
    /// approval relies on.
    digest: sha256::Hash,
    /// The federation it pays out on.
    federation: config::FederationId,
    /// The account the request pays out of, as the facade names it.
    account: MultispendAccount,
    proposer: MemberKey,
    /// The stability pool's request to pay out of the account to the proposer's payout account:
    /// what every approving member signs, and what the federation executes.
    request: BtcTransferRequest,
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl Proposal {
    /// Parses a proposal from its printed form.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for a malformed value, for one that is not
    /// signed by a member of its account, and for one written by another version of this SDK's
    /// encoding than the one this one reads.
    #[cfg_attr(feature = "uniffi", uniffi::constructor)]
    pub fn parse(proposal: String) -> Result<Proposal> {
        proposal.parse()
    }

    /// The federation the payment is made on.
    ///
    /// [`Multispend::approve`](crate::Multispend::approve) and
    /// [`Multispend::execute`](crate::Multispend::execute) refuse a proposal made on another one.
    pub fn federation(&self) -> FederationId {
        FederationId::from_upstream(self.federation)
    }

    /// The id of the account the payment comes out of.
    pub fn account_id(&self) -> MultispendAccountId {
        self.account.id()
    }

    /// The policy of the account the payment comes out of.
    pub fn policy(&self) -> Policy {
        self.account.policy()
    }

    /// How much the payment is for.
    pub fn amount(&self) -> Amount {
        Amount::from_msats(self.request.amount().msats)
    }

    /// The member who made the proposal, and who the payment goes to.
    ///
    /// Signed by that member, so it is who made the proposal. A member of the account can still
    /// hand out a proposal of their own in place of the one the others expect, and this is what
    /// tells the two apart: show it before asking a member to approve.
    pub fn proposer(&self) -> MemberKey {
        self.proposer
    }

    /// The proposal in its printed form, to hand to the other members.
    pub fn display(&self) -> String {
        self.to_string()
    }
}

impl Proposal {
    /// The account the payment comes out of.
    pub fn account(&self) -> MultispendAccount {
        self.account.clone()
    }

    /// What `proposer` signs to propose `request` on `federation`.
    pub(crate) fn digest_of(
        federation: config::FederationId,
        proposer: MemberKey,
        request: &BtcTransferRequest,
    ) -> sha256::Hash {
        ProposalBody::new(federation, proposer, request).digest()
    }

    /// The proposal `proposer` signed with `signature`, encoded once here.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) when `request` does not pay out of a
    /// multispend account, `proposer` is not a member of that account, or `signature` is not
    /// theirs over the proposal.
    pub(crate) fn signed(
        federation: config::FederationId,
        proposer: MemberKey,
        request: BtcTransferRequest,
        signature: schnorr::Signature,
    ) -> Result<Proposal> {
        let body = ProposalBody::new(federation, proposer, &request);
        let mut encoded = vec![VERSION];
        encoded.extend(
            ProposalWire {
                body: body.clone(),
                signature,
            }
            .consensus_encode_to_vec(),
        );
        Proposal::checked(encoded, body, &signature)
    }

    /// The proposal `encoded` is, once `body` passes every check and `signature` is its
    /// proposer's.
    fn checked(
        encoded: Vec<u8>,
        body: ProposalBody,
        signature: &schnorr::Signature,
    ) -> Result<Proposal> {
        let digest = body.digest();
        let account = account_paid_out_of(&body.request)?;
        let proposer = MemberKey::from_upstream(body.proposer);
        check_proposer(&account, proposer, digest, signature)?;
        Ok(Proposal {
            encoded,
            digest,
            federation: body.federation,
            account,
            proposer,
            request: body.request,
        })
    }

    /// The stability pool's request this proposal pays out with.
    pub(crate) fn request(&self) -> &BtcTransferRequest {
        &self.request
    }

    /// What an approval names this proposal by.
    pub(crate) fn digest(&self) -> sha256::Hash {
        self.digest
    }
}

impl core::fmt::Display for Proposal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&fedimint_core::base32::encode_prefixed_bytes(
            PROPOSAL_PREFIX,
            &self.encoded,
        ))
    }
}

impl core::str::FromStr for Proposal {
    type Err = Error;

    /// Parses a proposal from its printed form. Returns
    /// [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput) for a malformed value, for one
    /// that is not signed by a member of its account, and for one written in another version of
    /// the encoding.
    fn from_str(s: &str) -> Result<Proposal> {
        let encoded = decode("proposal", PROPOSAL_PREFIX, s)?;
        let ProposalWire { body, signature } = decode_wire("proposal", &encoded)?;
        Proposal::checked(encoded, body, &signature)
    }
}

/// One member's approval of a [`Proposal`].
///
/// Made by [`Multispend::approve`](crate::Multispend::approve) and handed back to whoever collects
/// approvals for [`Multispend::execute`](crate::Multispend::execute). It approves exactly one
/// proposal, and carries the member's signature over its payout request.
///
/// It round-trips through [`Display`](core::fmt::Display) and [`FromStr`](core::str::FromStr), as
/// `msapproval` followed by lowercase base32. The parse checks the structure, not the signature:
/// [`Multispend::execute`](crate::Multispend::execute) checks it against the proposal, and the
/// federation after it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct Approval {
    /// The encoding, version byte first: what `Display` prints.
    encoded: Vec<u8>,
    /// The digest of the proposal this approves.
    proposal: sha256::Hash,
    member: MemberKey,
    /// The member's BIP-340 signature over the proposal's payout request, as the stability pool
    /// checks it.
    signature: schnorr::Signature,
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl Approval {
    /// Parses an approval from its printed form.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for a malformed value, and for one
    /// written in another version of this SDK's encoding than the one this one reads.
    #[cfg_attr(feature = "uniffi", uniffi::constructor)]
    pub fn parse(approval: String) -> Result<Approval> {
        approval.parse()
    }

    /// The key of the member who approved.
    pub fn member(&self) -> MemberKey {
        self.member
    }

    /// Whether this approves `proposal`, and not some other one.
    pub fn approves(&self, proposal: &Proposal) -> bool {
        self.proposal == proposal.digest
    }

    /// The approval in its printed form, to hand to whoever executes the proposal.
    pub fn display(&self) -> String {
        self.to_string()
    }
}

impl Approval {
    /// `member`'s approval of the proposal `proposal` is the digest of, encoded once here.
    pub(crate) fn new(
        proposal: sha256::Hash,
        member: MemberKey,
        signature: schnorr::Signature,
    ) -> Approval {
        let wire = ApprovalWire {
            proposal,
            member: member.upstream(),
            signature,
        };
        let mut encoded = vec![VERSION];
        encoded.extend(wire.consensus_encode_to_vec());
        Approval {
            encoded,
            proposal,
            member,
            signature,
        }
    }

    /// The member's signature over the proposal's payout request.
    pub(crate) fn signature(&self) -> schnorr::Signature {
        self.signature
    }
}

impl core::fmt::Display for Approval {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&fedimint_core::base32::encode_prefixed_bytes(
            APPROVAL_PREFIX,
            &self.encoded,
        ))
    }
}

impl core::str::FromStr for Approval {
    type Err = Error;

    /// Parses an approval from its printed form. Returns
    /// [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput) for a malformed value, and for
    /// one written in another version of the encoding.
    fn from_str(s: &str) -> Result<Approval> {
        let encoded = decode("approval", APPROVAL_PREFIX, s)?;
        let wire: ApprovalWire = decode_wire("approval", &encoded)?;
        Ok(Approval {
            encoded,
            proposal: wire.proposal,
            member: MemberKey::from_upstream(wire.member),
            signature: wire.signature,
        })
    }
}

/// The multispend account `request` pays out of, or the refusal that says why it pays out of none.
///
/// Decoding a request checks the accounts' own invariants but not what the module's constructor
/// checks of a payout, so those are checked here: both accounts hold bitcoin, the payment leaves
/// the account, and it is for something.
fn account_paid_out_of(request: &BtcTransferRequest) -> Result<MultispendAccount> {
    let from = request.from();
    if from.acc_type() != AccountType::BtcDepositor
        || request.to().acc_type() != AccountType::BtcDepositor
    {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            "the proposal's payout request is not between bitcoin accounts",
        ));
    }
    if *request.to() == from.id() {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            "the proposal's payout request pays the account back into itself",
        ));
    }
    if request.amount() == fedimint_core::Amount::ZERO {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            "cannot pay out nothing",
        ));
    }
    let threshold = u32::try_from(from.threshold()).map_err(|_| {
        Error::new(
            ErrorCode::InvalidInput,
            "the proposal's account has an impossible threshold",
        )
    })?;
    let members = from
        .pub_keys()
        .copied()
        .map(MemberKey::from_upstream)
        .collect();
    MultispendAccount::derive(&Policy::new(members, threshold))
}

/// Refuses a proposal whose proposer is not a member of `account`, or did not sign `digest` with
/// `signature`.
fn check_proposer(
    account: &MultispendAccount,
    proposer: MemberKey,
    digest: sha256::Hash,
    signature: &schnorr::Signature,
) -> Result<()> {
    if !account.members().contains(&proposer) {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            format!("the proposal is made by {proposer}, who is not a member of the account"),
        ));
    }
    let (key, _) = proposer.upstream().x_only_public_key();
    SECP256K1
        .verify_schnorr(
            signature,
            &Message::from_digest(digest.to_byte_array()),
            &key,
        )
        .map_err(|_| {
            Error::new(
                ErrorCode::InvalidInput,
                "the proposal is not signed by the member it names as its proposer",
            )
        })
}

/// The approvals that let `proposal` be executed, one per member, or the refusal that says why
/// they do not.
///
/// Checked here, before anything is signed or sent: each approval is for this proposal and from a member of
/// its account, and there are as many distinct members as the threshold asks for. A member's
/// second approval is dropped rather than refused, since collecting the same one twice is an
/// ordinary thing for a relay to do. The signatures are checked when the payout is signed, and by the
/// federation after that.
pub(crate) fn approvals_for(proposal: &Proposal, approvals: &[Approval]) -> Result<Vec<Approval>> {
    let mut by_member = BTreeMap::new();
    for approval in approvals {
        if !approval.approves(proposal) {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "an approval is for a different proposal",
            ));
        }
        if !proposal.account.members().contains(&approval.member) {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                format!(
                    "an approval is from {}, who is not a member of the account",
                    approval.member
                ),
            ));
        }
        by_member
            .entry(approval.member)
            .or_insert_with(|| approval.clone());
    }
    let threshold = proposal.account.threshold();
    let have = u32::try_from(by_member.len()).unwrap_or(u32::MAX);
    if have < threshold {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            format!("{have} members approved, and the account needs {threshold}"),
        ));
    }
    Ok(by_member.into_values().collect())
}

/// `key`'s signature over `request`, as the stability pool checks a member's approval.
pub(crate) fn sign_request(key: &Keypair, request: &BtcTransferRequest) -> schnorr::Signature {
    key.sign_schnorr(Message::from(&TransferRequestId::from(request)))
}

/// `proposal`'s request signed with `approvals`, each filed under the index of its member's key
/// in the stability pool's account.
pub(crate) fn signed_request(
    proposal: &Proposal,
    approvals: &[Approval],
) -> Result<SignedBtcTransferRequest> {
    let request = proposal.request();
    let mut signatures = BTreeMap::new();
    for approval in approvals {
        let key = approval.member().upstream();
        let index = request
            .from()
            .pub_keys()
            .position(|member| *member == key)
            .ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidInput,
                    "an approval is not from one of the account's members",
                )
            })?;
        signatures.insert(index as u64, approval.signature());
    }
    SignedBtcTransferRequest::new(request.clone(), signatures).map_err(|err| {
        Error::new(
            ErrorCode::InvalidInput,
            format!("the approvals do not sign the payout: {err}"),
        )
    })
}

/// A proposal as it is encoded, after the version byte.
#[derive(Debug, Clone, PartialEq, Eq, Encodable, Decodable)]
struct ProposalWire {
    body: ProposalBody,
    /// The proposer's signature over the body's digest.
    signature: schnorr::Signature,
}

/// What a proposal says, which its proposer signs.
#[derive(Debug, Clone, PartialEq, Eq, Encodable, Decodable)]
struct ProposalBody {
    federation: config::FederationId,
    proposer: PublicKey,
    request: BtcTransferRequest,
}

impl ProposalBody {
    fn new(
        federation: config::FederationId,
        proposer: MemberKey,
        request: &BtcTransferRequest,
    ) -> ProposalBody {
        ProposalBody {
            federation,
            proposer: proposer.upstream(),
            request: request.clone(),
        }
    }

    /// What the proposer signs: the body under this encoding's version, after a domain of its
    /// own.
    fn digest(&self) -> sha256::Hash {
        let mut engine = sha256::Hash::engine();
        engine.input(PROPOSAL_DOMAIN);
        engine.input(&[VERSION]);
        engine.input(&self.consensus_encode_to_vec());
        sha256::Hash::from_engine(engine)
    }
}

/// An approval as it is encoded, after the version byte.
#[derive(Debug, Clone, PartialEq, Eq, Encodable, Decodable)]
struct ApprovalWire {
    proposal: sha256::Hash,
    member: PublicKey,
    signature: schnorr::Signature,
}

/// The bytes a printed `what` carries, version byte first, once the prefix is checked.
fn decode(what: &str, prefix: &str, s: &str) -> Result<Vec<u8>> {
    let encoded = fedimint_core::base32::decode_prefixed_bytes(prefix, s.trim()).map_err(|_| {
        Error::new(
            ErrorCode::InvalidInput,
            format!("not a multispend {what}: it has to start with {prefix} and be base32"),
        )
    })?;
    match encoded.first() {
        Some(&VERSION) => Ok(encoded),
        Some(version) => Err(Error::new(
            ErrorCode::InvalidInput,
            format!(
                "this multispend {what} is in version {version} of its encoding, and this SDK reads \
                 version {VERSION}"
            ),
        )),
        None => Err(Error::new(
            ErrorCode::InvalidInput,
            format!("this multispend {what} is empty"),
        )),
    }
}

/// The wire form after `encoded`'s version byte, all of it.
fn decode_wire<W>(what: &str, encoded: &[u8]) -> Result<W>
where
    W: Decodable,
{
    W::consensus_decode_whole(
        encoded.get(1..).unwrap_or_default(),
        &ModuleDecoderRegistry::default(),
    )
    .map_err(|err| {
        Error::new(
            ErrorCode::InvalidInput,
            format!("this multispend {what} is malformed: {err}"),
        )
    })
}

/// The first test member's proposal to pay `msats` out of the test members' 2-of-3 account to an
/// account of its own, made on `federation`.
#[cfg(test)]
pub(crate) fn test_proposal_on(federation: config::FederationId, msats: u64) -> Proposal {
    let [pair, ..] = super::account::test_keypairs();
    let proposer = MemberKey::from_upstream(pair.public_key());
    let request = test_request(msats);
    let digest = Proposal::digest_of(federation, proposer, &request);
    let signature = pair.sign_schnorr(Message::from_digest(digest.to_byte_array()));
    Proposal::signed(federation, proposer, request, signature).expect("a member's own proposal")
}

/// [`test_proposal_on`] the dummy federation, which the tests' facade runs on.
#[cfg(test)]
pub(crate) fn test_proposal(msats: u64) -> Proposal {
    test_proposal_on(config::FederationId::dummy(), msats)
}

/// A request to pay `msats` out of the test members' 2-of-3 account to the first member's own
/// account.
#[cfg(test)]
fn test_request(msats: u64) -> BtcTransferRequest {
    let [a, b, c] = super::account::test_keys();
    let account =
        MultispendAccount::derive(&Policy::new(vec![a, b, c], 2)).expect("a valid policy");
    let from = account.module_account().expect("a valid account");
    let to = stability_pool_common::Account::single(a.upstream(), AccountType::BtcDepositor);
    BtcTransferRequest::new(
        7,
        from,
        fedimint_core::Amount::from_msats(msats),
        to.id(),
        vec![],
        100,
    )
    .expect("a valid request")
}

#[cfg(test)]
mod tests;
