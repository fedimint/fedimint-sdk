//! Bitcoin addresses.

use fedimint_core::bitcoin;
use fedimint_core::bitcoin::address::NetworkUnchecked;

use super::Network;
use crate::{Error, ErrorCode};

/// A Bitcoin address, for on-chain withdrawals.
///
/// Parsing an `Address` only checks that the string is a well-formed
/// address for *some* Bitcoin network: it does not yet know which
/// federation it will be used with, so it cannot check network agreement at
/// parse time. That check happens later, when the address is used to
/// request an on-chain quote against a specific federation: if the
/// address's network does not match that federation's network, the call
/// fails with [`ErrorCode::NetworkMismatch`](crate::ErrorCode::NetworkMismatch)
/// rather than silently sending to the wrong chain. Sending needs no second
/// check, because [`Onchain::send`](crate::Onchain::send) takes only the
/// quote the address was bound into.
///
/// `Address` is opaque and round-trips through
/// [`Display`](core::fmt::Display) and [`FromStr`](core::str::FromStr) with
/// a validating parse.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Address {
    address: bitcoin::Address<NetworkUnchecked>,
}

impl Address {
    /// Wraps an already-parsed Bitcoin address.
    ///
    /// Crate-internal: this performs no validation of its own, so it is not
    /// part of the public API. Validation belongs in
    /// [`FromStr`](core::str::FromStr), which is the only way a caller
    /// outside this crate can build one.
    pub(crate) fn from_upstream(address: bitcoin::Address<NetworkUnchecked>) -> Self {
        Self { address }
    }

    /// The wrapped address, for the on-chain facade's quote and send calls.
    pub(crate) fn inner(&self) -> &bitcoin::Address<NetworkUnchecked> {
        &self.address
    }

    /// Every network this address could have been intended for.
    ///
    /// Crate-internal: this is what fills
    /// [`ErrorDetails::NetworkMismatch::compatible`](crate::ErrorDetails::NetworkMismatch)
    /// when an on-chain quote rejects an address. Deliberately a set rather
    /// than one network, because an encoding often does not pin one: a base58
    /// test-family address is valid for testnet3, testnet4, signet and regtest
    /// alike.
    pub(crate) fn compatible_networks(&self) -> Vec<Network> {
        // A validated `bitcoin::Address` keeps only a `NetworkKind` or a
        // `KnownHrp`, neither of which is exposed, so the question can only be
        // answered by asking each candidate
        // (bitcoin-0.32.102/src/address/mod.rs:721-728).
        Network::ALL
            .into_iter()
            .filter(|network| self.address.is_valid_for_network(network.to_bitcoin()))
            .collect()
    }

    /// The network prefix this address was actually spelled with, lowercased.
    ///
    /// Crate-internal: this is what fills
    /// [`ErrorDetails::NetworkMismatch::observed_prefix`](crate::ErrorDetails::NetworkMismatch).
    /// A segwit address reports its bech32 HRP (`"bc"`, `"tb"`, `"bcrt"`); a
    /// base58 address reports its leading version character (`"1"`, `"3"`,
    /// `"m"`, `"n"`, `"2"`).
    pub(crate) fn observed_prefix(&self) -> String {
        let rendered = self.address.assume_checked_ref().to_string().to_lowercase();
        // `KnownHrp` (bitcoin-0.32.102/src/address/mod.rs:194-236) has exactly
        // these three values, so scanning for them is exhaustive rather than a
        // guess, and the `1` guards against a base58 address that merely starts
        // with the same letters.
        for hrp in ["bc", "tb", "bcrt"] {
            if let Some(rest) = rendered.strip_prefix(hrp)
                && rest.starts_with('1')
            {
                return hrp.to_owned();
            }
        }
        rendered
            .chars()
            .next()
            .map(String::from)
            .unwrap_or_default()
    }
}

impl core::fmt::Display for Address {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // bitcoin 0.32 deliberately implements `Display` only for
        // `Address<NetworkChecked>` (address/mod.rs:797). `assume_checked_ref`
        // borrows the checked view without consuming or revalidating anything
        // (address/mod.rs:696-698), which is right here: this type is
        // documented as network-unchecked until a federation is in hand.
        core::fmt::Display::fmt(self.address.assume_checked_ref(), f)
    }
}

impl core::str::FromStr for Address {
    type Err = crate::Error;

    /// Parses a Bitcoin address from its canonical string form. Returns
    /// [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput) for a
    /// malformed value. Does not check network agreement; see the type
    /// documentation.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `bitcoin::address::ParseError` (address/error.rs:110-132) names no
        // secret, so its text is safe to pass on to a human.
        let address = s
            .trim()
            .parse::<bitcoin::Address<NetworkUnchecked>>()
            .map_err(|err| {
                Error::new(
                    ErrorCode::InvalidInput,
                    format!("invalid bitcoin address: {err}"),
                )
            })?;
        Ok(Self { address })
    }
}

#[cfg(test)]
mod tests;
