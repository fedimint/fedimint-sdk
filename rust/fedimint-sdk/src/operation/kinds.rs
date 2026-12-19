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
/// A deposit into a multispend account.
#[cfg(feature = "fedi-stability-pool")]
pub(crate) const MULTISPEND_DEPOSIT: &str = "multispend_deposit";
/// A payment out of a multispend account.
#[cfg(feature = "fedi-stability-pool")]
pub(crate) const MULTISPEND_TRANSFER: &str = "multispend_transfer";
/// Moving multispend payouts into the ecash balance.
#[cfg(feature = "fedi-stability-pool")]
pub(crate) const MULTISPEND_SWEEP: &str = "multispend_sweep";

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
    #[cfg(feature = "fedi-stability-pool")]
    MULTISPEND_DEPOSIT,
    #[cfg(feature = "fedi-stability-pool")]
    MULTISPEND_TRANSFER,
    #[cfg(feature = "fedi-stability-pool")]
    MULTISPEND_SWEEP,
];
