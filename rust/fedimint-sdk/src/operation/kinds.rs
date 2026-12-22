/// Ecash spent out of band.
pub(crate) const ECASH_SEND: &str = "ecash_send";
/// Ecash notes redeemed into the balance.
pub(crate) const ECASH_RECEIVE: &str = "ecash_receive";
/// An outgoing lightning payment.
pub(crate) const LN_SEND: &str = "ln_send";
/// An incoming lightning payment.
pub(crate) const LN_RECEIVE: &str = "ln_receive";
/// An on-chain withdrawal.
pub(crate) const ONCHAIN_SEND: &str = "onchain_send";
/// An on-chain deposit.
pub(crate) const ONCHAIN_RECEIVE: &str = "onchain_receive";
/// Restoring a wallet from its seed.
pub(crate) const RECOVERY: &str = "recovery";
/// A deposit into a multisig account.
#[cfg(feature = "multisig")]
pub(crate) const MULTISIG_DEPOSIT: &str = "multisig_deposit";
/// A payment out of a multisig account.
#[cfg(feature = "multisig")]
pub(crate) const MULTISIG_TRANSFER: &str = "multisig_transfer";
/// Moving multisig payouts into the ecash balance.
#[cfg(feature = "multisig")]
pub(crate) const MULTISIG_SWEEP: &str = "multisig_sweep";

/// Every tag above, so a test can walk every kind this build writes.
///
/// A tag added above and not added here is a tag no test in this module ever exercises.
pub(crate) const ALL: &[&str] = &[
    ECASH_SEND,
    ECASH_RECEIVE,
    LN_SEND,
    LN_RECEIVE,
    ONCHAIN_SEND,
    ONCHAIN_RECEIVE,
    RECOVERY,
    #[cfg(feature = "multisig")]
    MULTISIG_DEPOSIT,
    #[cfg(feature = "multisig")]
    MULTISIG_TRANSFER,
    #[cfg(feature = "multisig")]
    MULTISIG_SWEEP,
];
