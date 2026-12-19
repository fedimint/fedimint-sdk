//! Accounts held by a group, paid out of with the approval of enough of its members.

use std::sync::Arc;
use std::time::Duration;

use fedimint_api_client::api::FederationError;
use fedimint_client::Client;
use fedimint_client::module::{ClientModuleInstance, TransactionSubmitError};
use fedimint_core::bitcoin::hashes::Hash;
use fedimint_core::core::OperationId as UpstreamOperationId;
use fedimint_core::module::ModuleConsensusVersion;
use fedimint_core::secp256k1::{Keypair, Message};
use stability_pool_client::api::StabilityPoolApiExt as _;
use stability_pool_client::{OwnAccount, StabilityPoolClientModule};
use stability_pool_common::{
    BTC_TRANSFER_CONSENSUS_VERSION, BtcBalanceDepositMetadata, BtcTransferOutput,
    BtcTransferRequest, FiatOrAll, StabilityPoolOutput, StabilityPoolOutputV2,
};

use crate::federation::FederationInner;
use crate::operation::{DetailedOperationState, OperationDetails, OperationState, kinds, sealed};
use crate::{Amount, Error, ErrorCode, ErrorDetails, Operation, Result, Timestamp};

mod account;
mod activity;
mod driver;
mod proposal;

pub use account::{MemberKey, MultispendAccount, MultispendAccountId, Policy};
pub(crate) use driver::{MultispendDepositDriver, MultispendSweepDriver, MultispendTransferDriver};
pub use proposal::{Approval, Proposal};

use super::MODULE_KIND;

/// The stability pool version from which a deposit is taken: the one that pays out of multispend
/// accounts, [`BTC_TRANSFER_CONSENSUS_VERSION`], rather than the earlier one that already takes
/// deposits into them,
/// [`BTC_BALANCE_DEPOSIT_CONSENSUS_VERSION`](stability_pool_common::BTC_BALANCE_DEPOSIT_CONSENSUS_VERSION).
/// Money deposited before then
/// would be stuck in the account until the federation upgraded.
const DEPOSIT_VERSION: ModuleConsensusVersion = BTC_TRANSFER_CONSENSUS_VERSION;

/// How long a proposal stays valid: the federation refuses to pay one out once this has passed
/// since it was made.
const PROPOSAL_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long a sweep waits for the previous one on the same federation to finish.
///
/// Nothing locks in a payout account, so a sweep finishes as soon as the federation has accepted
/// its transactions. A sweep still running after this is reported as a `Timeout`, and no other
/// starts until it has ended.
const PREVIOUS_SWEEP_WAIT: Duration = Duration::from_secs(60);

/// The sweep last started on a federation, until it is known to have ended.
///
/// A sweep reads what the payout account holds, and one started while the previous one is still
/// claiming that would claim it again, and fail. Each federation has one of its own, so that one
/// slow to answer holds up no other.
pub(crate) type SweepLock = tokio::sync::Mutex<Option<UpstreamOperationId>>;

/// The multispend facade for one federation.
///
/// Obtained from [`FediStabilityPool::multispend`](crate::FediStabilityPool::multispend), on a
/// federation that runs Fedi's stability pool module (v2), which holds the accounts. An account
/// holds bitcoin.
///
/// A multispend account belongs to a group: several members, each with a key, and a threshold of
/// how many of them it takes to pay anything out. The account is described by its [`Policy`] and
/// needs no setting up on the federation: it exists from the first deposit. The flow:
///
/// 1. Each member takes its key for the group from [`member_key`](Multispend::member_key), and the
///    members agree on a [`Policy`]: who is in, and the threshold.
/// 2. [`account`](Multispend::account) turns the policy into its [`MultispendAccount`], the same one
///    for every member.
/// 3. Anyone [`deposit`](Multispend::deposit)s into it from their ecash balance.
/// 4. A member who wants money out makes a [`Proposal`] with [`propose`](Multispend::propose),
///    signed as theirs. Each member who agrees [`approve`](Multispend::approve)s it, and once enough
///    have, anyone [`execute`](Multispend::execute)s it with their approvals. The proposer's own
///    approval counts toward the threshold like any other member's, and is not implied by the
///    proposal: a proposer who agrees approves too.
/// 5. An executed proposal pays the member who proposed it. That member's
///    [`sweep`](Multispend::sweep) moves what it was paid into its ecash balance.
///
/// The application moves keys, proposals and approvals between the members, over whatever channel
/// it has, and keeps the group's policy. Neither this crate nor the federation keeps a list of a
/// member's groups. The channel is never trusted with money: the federation pays out only on the
/// signatures of enough of the account's members.
///
/// A deposit, a payout or a sweep is recorded when the call that starts it returns. If the
/// application stops before that, the federation can still carry it out, and the activity then
/// lists it as an operation of [`Unknown`](crate::OperationKind::Unknown) kind. Check the
/// account's [`balance`](Multispend::balance) before starting it again.
///
/// What the federation's stability pool adds:
///
/// - The federation has a minimum amount for deposits and payouts. A deposit below it, and a
///   proposal to pay out less than it without emptying the account, are refused with
///   [`InvalidInput`](crate::ErrorCode::InvalidInput).
/// - A proposal stays valid for a week. Executing it later ends the payout
///   [`Failed`](MultispendTransferState::Failed).
/// - Deposits and payouts need the federation's stability pool at version 2.2 or later. Until
///   then they are refused with [`NotSupported`](crate::ErrorCode::NotSupported). The module takes
///   deposits from 2.1, but pays out only from 2.2, so a deposit is refused until the group could
///   move it again.
/// - A payout goes to the proposer's own payout account in the stability pool, which
///   [`sweep`](Multispend::sweep) empties into the ecash balance.
///
/// Like every other facade's, a call that needs the federation fails with
/// [`FederationClosed`](crate::ErrorCode::FederationClosed) once it is closed. The one that does
/// not need it keeps answering: [`account`](Multispend::account), which is computed locally.
#[derive(Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct Multispend {
    inner: Arc<MultispendInner>,
}

impl core::fmt::Debug for Multispend {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Multispend")
            .field("federation", &self.inner.federation.id)
            .finish()
    }
}

// Exported as they are: every argument and return type here already crosses. The calls in the next
// block are adapted in `ffi/multispend.rs`: they take a record by reference or a list of objects, or
// return an operation.
#[cfg_attr(
    all(feature = "uniffi", not(target_family = "wasm")),
    uniffi::export(async_runtime = "tokio")
)]
#[cfg_attr(all(feature = "uniffi", target_family = "wasm"), uniffi::export)]
impl Multispend {
    /// This member's key for `group`.
    ///
    /// `group` is any name the application gives the group, the same on every member's device.
    /// The same group always gives the same key, from this seed, and different groups give
    /// unrelated keys, so that two groups cannot be linked through a shared key. Restoring the
    /// seed restores every key.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for an empty `group`, and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn member_key(&self, group: &str) -> Result<MemberKey> {
        check_group(group)?;
        let client = self.inner.federation.client(false).await?;
        let key = module(&client)?.derive_multispend_group_key(group.to_owned());
        Ok(MemberKey::from_upstream(key.public_key()))
    }

    /// What `account` holds.
    ///
    /// Read from the federation, so it can be shown to any member, and to anyone else who knows
    /// the policy. An account nothing was ever deposited into holds zero.
    ///
    /// # Errors
    ///
    /// [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable), and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn balance(&self, account: &MultispendAccount) -> Result<Amount> {
        let client = self.inner.federation.client(false).await?;
        let sync = module(&client)?
            .api
            .account_sync(account.module_account()?.id())
            .await
            .map_err(unreachable)?;
        let held = sync.staged_balance + sync.locked_balance + sync.idle_balance;
        Ok(Amount::from_msats(held.msats))
    }

    /// Approves `proposal`, as this member of `group`.
    ///
    /// Show the member the proposal's [`proposer`](Proposal::proposer), who the payment goes to,
    /// its [`amount`](Proposal::amount) and its account before calling this: an approval is a
    /// signature that lets the payment through once enough members have given theirs. Another
    /// member can hand out a proposal of their own in place of the one expected, and the proposer
    /// is what tells them apart. The proposal is checked first, so a proposal whose contents do
    /// not match what it says it pays is refused rather than signed.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for an empty `group`, for a proposal made
    /// on another federation, and when this member's key for `group` is not one of the account's
    /// members (a different group name, most often), and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn approve(&self, group: &str, proposal: &Proposal) -> Result<Approval> {
        check_group(group)?;
        self.check_origin(proposal)?;
        let client = self.inner.federation.client(false).await?;
        let key = self.member_keypair_of(&client, group, &proposal.account())?;
        let signature = proposal::sign_request(&key, proposal.request());
        Ok(Approval::new(
            proposal.digest(),
            MemberKey::from_upstream(key.public_key()),
            signature,
        ))
    }

    /// Proposes paying `amount` out of `account` to this member of `group`.
    ///
    /// Nothing moves yet, and nothing is sent anywhere: hand the returned proposal to the other
    /// members to [`approve`](Multispend::approve), then [`execute`](Multispend::execute) it with
    /// their approvals. The proposal is signed with this member's key for `group`, and names this
    /// member as its [`proposer`](Proposal::proposer). The payment goes to the proposer, whoever
    /// executes it, and [`sweep`](Multispend::sweep) then moves it into the proposer's ecash
    /// balance.
    ///
    /// A proposal does not stay valid for ever: the federation refuses one executed too long after
    /// it was made, and the payout then ends [`Failed`](MultispendTransferState::Failed).
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for an empty `group`, for a zero amount,
    /// for one below the federation's minimum that does not empty the account, and when this
    /// member's key for `group` is not one of the account's members (a different group name, most
    /// often), [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable), and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn propose(
        &self,
        group: &str,
        account: &MultispendAccount,
        amount: Amount,
    ) -> Result<Proposal> {
        check_group(group)?;
        if amount.msats() == 0 {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "cannot pay out nothing",
            ));
        }
        let client = self.inner.federation.client(false).await?;
        let key = self.member_keypair_of(&client, group, account)?;
        let module = module(&client)?;
        let from = account.module_account()?;
        let amount = fedimint_core::Amount::from_msats(amount.msats());
        let sync = module
            .api
            .account_sync(from.id())
            .await
            .map_err(unreachable)?;
        // The module would refuse to pay this out, and leave what remains stuck below it.
        let minimum = module.cfg.min_allowed_seek;
        if amount < minimum && amount != sync.staged_balance {
            return Err(invalid(format!(
                "the federation pays out of multispend accounts {minimum} or more, or all they hold"
            )));
        }
        let valid_until_cycle = sync.current_cycle.idx
            + PROPOSAL_LIFETIME
                .as_secs()
                .div_ceil(module.cfg.cycle_duration.as_secs().max(1));
        // The payout goes to the proposer's own payout account, which `sweep` empties.
        let to = module.own_account(OwnAccount::MultispendBtcPayout).id();
        let request =
            BtcTransferRequest::new(nonce(), from, amount, to, Vec::new(), valid_until_cycle)
                .map_err(|err| invalid(format!("the payout cannot be proposed: {err}")))?;
        let federation = self.inner.federation.id;
        let proposer = MemberKey::from_upstream(key.public_key());
        let digest = Proposal::digest_of(federation, proposer, &request);
        let signature = key.sign_schnorr(Message::from_digest(digest.to_byte_array()));
        // Checked here as the parse checks it, so a request the module builds in a shape the
        // parse refuses fails the member who proposes rather than every member asked to approve.
        Proposal::signed(federation, proposer, request, signature).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("the proposal does not check out: {}", err.message),
            )
        })
    }
}

impl Multispend {
    /// The account `policy` describes.
    ///
    /// Computed here, without asking the federation: every member who holds the same policy gets
    /// the same account, whatever order the members are listed in.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for a policy with no members, with a
    /// member listed twice, or with a threshold of zero or above the number of members.
    pub fn account(&self, policy: &Policy) -> Result<MultispendAccount> {
        MultispendAccount::derive(policy)
    }

    /// Moves `amount` from the ecash balance into `account`.
    ///
    /// Anyone can deposit into an account, member or not. The deposit is final once
    /// [`Done`](MultispendDepositState::Done): from then on only the account's members, enough of
    /// them, can move the money again.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for a zero amount or one below the
    /// federation's minimum, [`InsufficientBalance`](crate::ErrorCode::InsufficientBalance),
    /// [`NotSupported`](crate::ErrorCode::NotSupported) when the federation cannot pay out of
    /// multispend accounts yet, and so takes no deposits into them either,
    /// [`Recovering`](crate::ErrorCode::Recovering) while a recovery for this federation is
    /// incomplete, [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable),
    /// [`Storage`](crate::ErrorCode::Storage) and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn deposit(
        &self,
        account: &MultispendAccount,
        amount: Amount,
    ) -> Result<Operation<MultispendDepositState>> {
        if amount.msats() == 0 {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "cannot deposit nothing",
            ));
        }
        let federation = &self.inner.federation;
        federation.ensure_open()?;
        let client = federation.client(true).await?;
        let module = module(&client)?;
        let to = account.module_account()?;
        let msats = fedimint_core::Amount::from_msats(amount.msats());
        let minimum = module.cfg.min_allowed_seek;
        if msats < minimum {
            return Err(invalid(format!(
                "the federation takes deposits into multispend accounts of {minimum} or more"
            )));
        }
        require_version(
            &module,
            DEPOSIT_VERSION,
            "deposits into multispend accounts",
        )
        .await?;
        let id = module
            .deposit_to_btc_balance(to.id(), msats, BtcBalanceDepositMetadata(Vec::new()), ())
            .await;
        let id = match id {
            Ok(id) => id,
            Err(err) => {
                return Err(submit_error(&client, err.as_ref(), Some(msats), "the deposit").await);
            }
        };
        let details = MultispendDepositDetails {
            account_id: account.id(),
            amount,
            created_at: Timestamp::from_epoch_millis(crate::db::now_millis()),
        };
        // Written while `client` is still held, as `Driver::subscribe` asks of every facade.
        federation
            .create_operation(
                id,
                kinds::MULTISPEND_DEPOSIT,
                MODULE_KIND,
                &driver::DepositDetailsWire::from(&details),
                Arc::new(MultispendDepositDriver::default()),
            )
            .await
    }

    /// Pays out `proposal`, with `approvals` from enough of its account's members.
    ///
    /// Anyone holding the proposal and the approvals can execute it, member or not; the payment
    /// goes to the member who proposed it either way. A member's approval passed twice counts
    /// once. The operation reaches [`Done`](MultispendTransferState::Done) when the federation has
    /// paid out, and [`Failed`](MultispendTransferState::Failed) when it refuses to: a signature it
    /// does not accept, an account that no longer holds enough, or a proposal that has expired.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for a proposal made on another federation,
    /// an approval of a different proposal, from someone who is not a member, or whose signature
    /// is not the member's over the proposal, and fewer approvals than the account's threshold,
    /// [`NotSupported`](crate::ErrorCode::NotSupported) when the federation cannot pay out of
    /// multispend accounts yet,
    /// [`Recovering`](crate::ErrorCode::Recovering) while a recovery for this federation is
    /// incomplete, [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable),
    /// [`Storage`](crate::ErrorCode::Storage) and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn execute(
        &self,
        proposal: &Proposal,
        approvals: &[Approval],
    ) -> Result<Operation<MultispendTransferState>> {
        self.check_origin(proposal)?;
        let approvals = proposal::approvals_for(proposal, approvals)?;
        // Checked before the federation is asked anything, so a bad approval is named as one.
        let signed_request = proposal::signed_request(proposal, &approvals)?;
        let federation = &self.inner.federation;
        federation.ensure_open()?;
        let client = federation.client(true).await?;
        let module = module(&client)?;
        require_version(
            &module,
            BTC_TRANSFER_CONSENSUS_VERSION,
            "payouts out of multispend accounts",
        )
        .await?;
        let output =
            StabilityPoolOutput::V2(StabilityPoolOutputV2::BtcTransfer(BtcTransferOutput {
                signed_request,
            }));
        let id = match module
            .submit_transfer(output, OwnAccount::MultispendBtcPayout, ())
            .await
        {
            Ok(id) => id,
            Err(err) => return Err(submit_error(&client, err.as_ref(), None, "the payout").await),
        };
        let details = MultispendTransferDetails {
            account_id: proposal.account_id(),
            amount: proposal.amount(),
            created_at: Timestamp::from_epoch_millis(crate::db::now_millis()),
        };
        federation
            .create_operation(
                id,
                kinds::MULTISPEND_TRANSFER,
                MODULE_KIND,
                &driver::TransferDetailsWire::from(&details),
                Arc::new(MultispendTransferDriver::default()),
            )
            .await
    }

    /// Moves everything multispend accounts paid out to this member into its ecash balance, or
    /// returns `None` when nothing is waiting.
    ///
    /// What [`execute`](Multispend::execute) pays out waits for this, whoever executed it: call it
    /// once a payout this member proposed is [`Done`](MultispendTransferState::Done), and when the
    /// application starts, to collect any payout that finished while it was not running.
    ///
    /// The sweep takes whatever is waiting when the federation processes it, a payout that lands
    /// in the meantime included, so how much it moved is known once it is
    /// [`Done`](MultispendSweepState::Done).
    ///
    /// # Errors
    ///
    /// [`Recovering`](crate::ErrorCode::Recovering) while a recovery for this federation is
    /// incomplete, [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable),
    /// [`Storage`](crate::ErrorCode::Storage) and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn sweep(&self) -> Result<Option<Operation<MultispendSweepState>>> {
        let federation = &self.inner.federation;
        federation.ensure_open()?;
        let client = federation.client(true).await?;
        // Held until this sweep has started or found nothing to start. A call dropped on the way
        // leaves the previous sweep recorded, for the next call to wait for.
        let mut pending = federation.multispend_sweep().lock().await;
        if let Some(previous) = *pending {
            match fedimint_core::runtime::timeout(
                PREVIOUS_SWEEP_WAIT,
                driver::sweep_finished(&client, previous),
            )
            .await
            {
                Ok(Ok(())) => *pending = None,
                Ok(Err(err)) => return Err(err),
                Err(_) => {
                    return Err(Error::new(
                        ErrorCode::Timeout,
                        "the previous sweep on this federation has not finished yet",
                    ));
                }
            }
        }
        let module = module(&client)?;
        let payout = module.own_account(OwnAccount::MultispendBtcPayout);
        let sync = module
            .api
            .account_sync(payout.id())
            .await
            .map_err(unreachable)?;
        if sync.staged_balance + sync.idle_balance == fedimint_core::Amount::ZERO {
            return Ok(None);
        }
        // Nothing locks in a payout account, so unlocking everything frees what is staged when
        // the federation runs the unlock, and the withdrawal that follows claims it along with any
        // idle balance. How much that was, the sweep's `Done` state says. Idle balance alone is
        // what an unlock leaves when its withdrawal never completed.
        let started = if sync.staged_balance != fedimint_core::Amount::ZERO {
            module
                .withdraw(OwnAccount::MultispendBtcPayout, FiatOrAll::All, ())
                .await
        } else {
            module
                .withdraw_idle_balance(OwnAccount::MultispendBtcPayout, sync.idle_balance, ())
                .await
        };
        let (id, _) = match started {
            Ok(started) => started,
            Err(err) => return Err(submit_error(&client, err.as_ref(), None, "the sweep").await),
        };
        *pending = Some(id);
        drop(pending);
        let details = MultispendSweepDetails {
            amount: None,
            created_at: Timestamp::from_epoch_millis(crate::db::now_millis()),
        };
        federation
            .create_operation(
                id,
                kinds::MULTISPEND_SWEEP,
                MODULE_KIND,
                &driver::SweepDetailsWire::from(&details),
                Arc::new(MultispendSweepDriver::default()),
            )
            .await
            .map(Some)
    }

    /// Builds the facade. Handed out by `FediStabilityPool::multispend`.
    pub(crate) fn new(federation: Arc<FederationInner>) -> Multispend {
        Multispend {
            inner: Arc::new(MultispendInner { federation }),
        }
    }

    /// This member's key pair for `group`, whose public key has to be one of `account`'s members.
    fn member_keypair_of(
        &self,
        client: &Client,
        group: &str,
        account: &MultispendAccount,
    ) -> Result<Keypair> {
        // The same group always gives the same key, from the client's seed, and different groups
        // give unrelated keys.
        let key = module(client)?.derive_multispend_group_key(group.to_owned());
        if !account
            .members()
            .contains(&MemberKey::from_upstream(key.public_key()))
        {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "this member's key for that group is not one of the account's members",
            ));
        }
        Ok(key)
    }

    /// Refuses a proposal made on another federation.
    fn check_origin(&self, proposal: &Proposal) -> Result<()> {
        if proposal.federation().inner() != self.inner.federation.id {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "the proposal was made on another federation",
            ));
        }
        Ok(())
    }
}

/// Refuses an empty group name, which would give every unnamed group the same key.
fn check_group(group: &str) -> Result<()> {
    if group.is_empty() {
        return Err(Error::new(ErrorCode::InvalidInput, "a group needs a name"));
    }
    Ok(())
}

/// The stability pool module of `client`.
fn module(client: &Client) -> Result<ClientModuleInstance<'_, StabilityPoolClientModule>> {
    client
        .get_first_module::<StabilityPoolClientModule>()
        .map_err(|err| internal(format!("the stability pool module is not running: {err}")))
}

/// Refuses what the federation's stability pool cannot do yet, `what` saying what that is.
async fn require_version(
    module: &ClientModuleInstance<'_, StabilityPoolClientModule>,
    version: ModuleConsensusVersion,
    what: &str,
) -> Result<()> {
    let active = module
        .api
        .module_consensus_version()
        .await
        .map_err(unreachable)?;
    check_version(active, version, what)
}

/// [`require_version`] once the federation has said which version it runs.
fn check_version(
    active: ModuleConsensusVersion,
    version: ModuleConsensusVersion,
    what: &str,
) -> Result<()> {
    if active < version {
        return Err(Error::new(
            ErrorCode::NotSupported,
            format!(
                "the federation's stability pool takes {what} from version {version}, and runs \
                 {active}"
            ),
        ));
    }
    Ok(())
}

/// A random nonce for a payout request, so that two requests for the same payout differ.
fn nonce() -> u64 {
    let id = UpstreamOperationId::new_random();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&id.0[..8]);
    u64::from_le_bytes(bytes)
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidInput, message)
}

fn internal(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::Internal, message)
}

fn unreachable(err: impl core::fmt::Display) -> Error {
    Error::new(
        ErrorCode::FederationUnreachable,
        format!("the federation did not answer: {err}"),
    )
}

/// `err` and every error under it, outermost first: what the module's errors are made of.
fn causes<'a>(
    err: &'a (dyn std::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(Some(err), |err| err.source())
}

/// `err` with every error under it, as one message.
fn chain(err: &(dyn std::error::Error + 'static)) -> String {
    causes(err)
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}

/// What a transaction the module could not submit is reported as, `what` naming it.
///
/// A transaction that needs more ecash than the balance holds is refused for that. When it was to
/// spend `required`, the balance is read again for the figures.
async fn submit_error(
    client: &Client,
    err: &(dyn std::error::Error + Send + Sync + 'static),
    required: Option<fedimint_core::Amount>,
    what: &str,
) -> Error {
    if let Some(err) = causes(err).find_map(|err| err.downcast_ref::<FederationError>()) {
        return unreachable(err);
    }
    let short = causes(err).any(|err| {
        err.downcast_ref::<TransactionSubmitError>()
            .is_some_and(TransactionSubmitError::is_insufficient_funds)
    });
    if !short {
        return internal(format!("{what} could not be submitted: {}", chain(err)));
    }
    let message = format!("the ecash balance cannot fund {what}");
    let Some(required) = required else {
        return Error::new(ErrorCode::InsufficientBalance, message);
    };
    match client.get_balance_for_btc().await {
        Ok(available) => Error::with_details(
            ErrorCode::InsufficientBalance,
            message,
            ErrorDetails::InsufficientBalance {
                required: Amount::from_msats(required.msats),
                available: Amount::from_msats(available.msats),
            },
        ),
        Err(_) => Error::new(ErrorCode::InsufficientBalance, message),
    }
}

/// The federation a [`Multispend`] facade operates on.
///
/// The federation rather than a module handle, because a facade outlives the client behind it: a
/// call on a closed federation has to report `FederationClosed` rather than find nothing to talk
/// to.
struct MultispendInner {
    federation: Arc<FederationInner>,
}

/// The progress of a [`Multispend::deposit`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum MultispendDepositState {
    /// The deposit has been submitted to the federation.
    Created,
    /// The federation accepted the deposit: the account holds it. The change from the ecash this
    /// paid with is still being issued.
    Accepted,
    /// Final: the account holds the deposit, and the change is back in the ecash balance.
    Done,
    /// Final: the deposit did not go through.
    Failed {
        /// Human-readable explanation. Diagnostic only, not a stable contract, and not something
        /// to match on.
        reason: String,
    },
}

impl sealed::Sealed for MultispendDepositState {}

impl OperationState for MultispendDepositState {
    fn is_final(&self) -> bool {
        match self {
            MultispendDepositState::Created | MultispendDepositState::Accepted => false,
            MultispendDepositState::Done | MultispendDepositState::Failed { .. } => true,
        }
    }
}

/// The progress of a [`Multispend::execute`]: a payment out of a multispend account to the member who
/// proposed it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum MultispendTransferState {
    /// The payment has been submitted to the federation.
    Created,
    /// Final: the federation paid it. The proposer collects it with
    /// [`Multispend::sweep`].
    Done,
    /// Final: the federation refused it.
    Failed {
        /// Human-readable explanation. Diagnostic only, not a stable contract, and not something
        /// to match on.
        reason: String,
    },
}

impl sealed::Sealed for MultispendTransferState {}

impl OperationState for MultispendTransferState {
    fn is_final(&self) -> bool {
        match self {
            MultispendTransferState::Created => false,
            MultispendTransferState::Done | MultispendTransferState::Failed { .. } => true,
        }
    }
}

/// The progress of a [`Multispend::sweep`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum MultispendSweepState {
    /// The sweep has been submitted to the federation.
    Created,
    /// The federation accepted it, and is issuing the ecash.
    Accepted,
    /// Final: the swept value is in the ecash balance.
    Done {
        /// How much the sweep moved into the ecash balance, before the fee for issuing it.
        amount: Amount,
    },
    /// Final: the sweep did not go through, and what was waiting is still waiting.
    Failed {
        /// Human-readable explanation. Diagnostic only, not a stable contract, and not something
        /// to match on.
        reason: String,
    },
}

impl sealed::Sealed for MultispendSweepState {}

impl OperationState for MultispendSweepState {
    fn is_final(&self) -> bool {
        match self {
            MultispendSweepState::Created | MultispendSweepState::Accepted => false,
            MultispendSweepState::Done { .. } | MultispendSweepState::Failed { .. } => true,
        }
    }
}

/// What a [`Multispend::deposit`] is, as opposed to where it has got to.
///
/// Every field is fixed when the deposit is made.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[non_exhaustive]
pub struct MultispendDepositDetails {
    /// The account deposited into.
    pub account_id: MultispendAccountId,
    /// How much went into the account. The fee for spending the ecash it came from is on top.
    pub amount: Amount,
    /// When the deposit was made, by this device's clock.
    pub created_at: Timestamp,
}

impl sealed::Sealed for MultispendDepositDetails {}

impl OperationDetails for MultispendDepositDetails {}

impl DetailedOperationState for MultispendDepositState {
    type Details = MultispendDepositDetails;
}

/// What a [`Multispend::execute`] is, as opposed to where it has got to.
///
/// Every field is fixed when the proposal is executed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[non_exhaustive]
pub struct MultispendTransferDetails {
    /// The account paid out of.
    pub account_id: MultispendAccountId,
    /// How much the proposal pays.
    pub amount: Amount,
    /// When the proposal was executed, by this device's clock.
    pub created_at: Timestamp,
}

impl sealed::Sealed for MultispendTransferDetails {}

impl OperationDetails for MultispendTransferDetails {}

impl DetailedOperationState for MultispendTransferState {
    type Details = MultispendTransferDetails;
}

/// What a [`Multispend::sweep`] is, as opposed to where it has got to.
///
/// Every field but [`amount`](MultispendSweepDetails::amount) is fixed when the sweep starts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[non_exhaustive]
pub struct MultispendSweepDetails {
    /// How much the sweep moved into the ecash balance, before the fee for issuing it: the amount
    /// its [`Done`](MultispendSweepState::Done) state carries.
    ///
    /// `None` until then, and for a sweep that failed.
    pub amount: Option<Amount>,
    /// When the sweep started, by this device's clock.
    pub created_at: Timestamp,
}

impl sealed::Sealed for MultispendSweepDetails {}

impl OperationDetails for MultispendSweepDetails {}

impl DetailedOperationState for MultispendSweepState {
    type Details = MultispendSweepDetails;
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;
