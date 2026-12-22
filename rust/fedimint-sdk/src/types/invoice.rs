//! Bolt11 lightning invoices.

use fedimint_ln_common::lightning_invoice::{self, Bolt11InvoiceDescriptionRef, Currency};

use super::{Amount, Network, Timestamp};
use crate::{Error, ErrorCode};

/// A parsed bolt11 lightning invoice.
///
/// `Bolt11Invoice` is opaque: callers obtain one by parsing an invoice
/// string a payee gave them, read it through the accessors below, and pass
/// it to a quote call; they never construct or reassemble one field by
/// field. It round-trips through [`Display`](core::fmt::Display) and
/// [`FromStr`](core::str::FromStr) with a validating parse. `Display` writes
/// the canonical lowercase bolt11 string, without the surrounding whitespace
/// or `lightning:` scheme the parse accepts.
#[derive(Debug, Clone)]
pub struct Bolt11Invoice {
    invoice: lightning_invoice::Bolt11Invoice,
}

impl Bolt11Invoice {
    /// The amount encoded in the invoice, or `None` if the invoice is
    /// amountless (the payer would choose the amount).
    ///
    /// `None` means the invoice cannot be paid through this SDK at all, and
    /// no amount the caller supplies can change that: Fedimint does not
    /// support paying amountless BOLT11 invoices, deliberately, because it
    /// cannot be done safely. Quoting such an invoice fails with
    /// [`ErrorCode::AmountlessInvoice`](crate::ErrorCode::AmountlessInvoice),
    /// so checking this accessor is how an application declines the invoice
    /// with a useful message instead of surfacing a failed quote.
    pub fn amount(&self) -> Option<Amount> {
        // Already millisatoshis upstream
        // (lightning-invoice-0.34.1/src/lib.rs:1639).
        self.invoice.amount_milli_satoshis().map(Amount::from_msats)
    }

    /// The invoice's human-readable description, as embedded by the payee.
    /// Empty if the invoice carries no description (some invoices instead
    /// embed a hash of an out-of-band description, which this accessor does
    /// not resolve).
    pub fn description(&self) -> String {
        // `description()` returns one of two variants
        // (lightning-invoice-0.34.1/src/lib.rs:1472). `Description`'s `Display`
        // replaces control characters, which matters because this text is
        // attacker-controlled and ends up in a UI.
        match self.invoice.description() {
            Bolt11InvoiceDescriptionRef::Direct(description) => description.to_string(),
            Bolt11InvoiceDescriptionRef::Hash(_) => String::new(),
        }
    }

    /// The point in time after which this invoice is no longer payable.
    pub fn expires_at(&self) -> Timestamp {
        // Upstream returns `None` when the timestamp plus the expiry overflows
        // a `Duration` (lightning-invoice-0.34.1/src/lib.rs:1522). Saturating
        // is the honest reading of "no longer payable after this", and the
        // accessor must not panic.
        let millis = self.invoice.expires_at().map_or(u64::MAX, |since_epoch| {
            u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX)
        });
        Timestamp::from_epoch_millis(millis)
    }

    /// Whether this invoice's expiry has already passed, as of now.
    ///
    /// This is a convenience over comparing [`Bolt11Invoice::expires_at`] to
    /// the current time; it does not contact the federation or the payee, so
    /// a `false` result is not itself a guarantee that a payment attempt
    /// will succeed.
    pub fn is_expired(&self) -> bool {
        // Upstream's own `is_expired` calls `SystemTime::now`, which traps on
        // bare wasm32-unknown-unknown. `fedimint_core::time::now`
        // (fedimint-core/src/time.rs) reads the JS clock there, and
        // `would_expire` is the variant that takes "now" as an argument
        // (lightning-invoice-0.34.1/src/lib.rs:1566).
        let now = fedimint_core::time::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        self.invoice.would_expire(now)
    }

    /// Wraps an already-parsed bolt11 invoice.
    ///
    /// Crate-internal: this performs no validation of its own, so it is not
    /// part of the public API. Validation belongs in
    /// [`FromStr`](core::str::FromStr), which is the only way a caller
    /// outside this crate can build one.
    pub(crate) fn from_upstream(invoice: lightning_invoice::Bolt11Invoice) -> Self {
        Self { invoice }
    }

    /// The wrapped invoice, for the lightning facade's route-hint and payee checks.
    pub(crate) fn inner(&self) -> &lightning_invoice::Bolt11Invoice {
        &self.invoice
    }

    /// The network this invoice's BOLT11 currency names, or `None` for a
    /// currency this crate's [`Network`] cannot represent.
    ///
    /// Crate-internal: this is what an on-chain-network comparison at quote
    /// time reads. `None` is a real answer, not a failure: a simnet invoice
    /// names a network the SDK has no variant for, and that still proves a
    /// mismatch against any federation.
    pub(crate) fn network(&self) -> Option<Network> {
        // Matched here rather than through upstream's `From<Currency> for
        // Network` (lightning-invoice-0.34.1/src/lib.rs:468-478), which
        // collapses `Simnet` into `Regtest` and would report a network the
        // invoice never named.
        //
        // `BitcoinTestnet` is BOLT11's `tb` prefix, which testnet3 and testnet4 both use,
        // so this single answer of `Network::Testnet` cannot distinguish them. The
        // lightning facade must expand it into `{Testnet, Testnet4}` when it fills
        // `ErrorDetails::NetworkMismatch::compatible`, rather than reporting testnet3 alone.
        match self.invoice.currency() {
            Currency::Bitcoin => Some(Network::Bitcoin),
            Currency::BitcoinTestnet => Some(Network::Testnet),
            Currency::Regtest => Some(Network::Regtest),
            Currency::Signet => Some(Network::Signet),
            Currency::Simnet => None,
        }
    }

    /// The BOLT11 currency prefix this invoice was spelled with, lowercased.
    ///
    /// Crate-internal: this is what fills
    /// [`ErrorDetails::NetworkMismatch::observed_prefix`](crate::ErrorDetails::NetworkMismatch),
    /// and it is the only field that can describe a currency this SDK has no
    /// name for.
    pub(crate) fn observed_prefix(&self) -> String {
        // The same table upstream's `Display for Currency` uses
        // (lightning-invoice-0.34.1/src/ser.rs:194-200).
        match self.invoice.currency() {
            Currency::Bitcoin => "bc",
            Currency::BitcoinTestnet => "tb",
            Currency::Regtest => "bcrt",
            Currency::Signet => "tbs",
            Currency::Simnet => "sb",
        }
        .to_owned()
    }
}

impl core::fmt::Display for Bolt11Invoice {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Re-encodes the signed invoice as canonical lowercase bolt11
        // (lightning-invoice-0.34.1/src/ser.rs:152-156).
        core::fmt::Display::fmt(&self.invoice, f)
    }
}

impl core::str::FromStr for Bolt11Invoice {
    type Err = crate::Error;

    /// Parses a bolt11 invoice from its canonical string form, ignoring
    /// surrounding whitespace and a `lightning:` URI scheme in any case, as a
    /// QR code often carries. A `bitcoin:` (BIP-21) URI is not accepted.
    /// Returns [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput)
    /// for a malformed value.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const SCHEME: &str = "lightning:";
        let s = s.trim();
        let bolt11 = match s.get(..SCHEME.len()) {
            Some(scheme) if scheme.eq_ignore_ascii_case(SCHEME) => &s[SCHEME.len()..],
            _ => s,
        };
        // An expired invoice still parses: expiry is refused at quote time,
        // where the caller can be told something useful about it. Upstream's
        // `ParseOrSemanticError` names a structural problem, not the invoice,
        // so its text may be passed on.
        let invoice = bolt11
            .parse::<lightning_invoice::Bolt11Invoice>()
            .map_err(|err| {
                Error::new(
                    ErrorCode::InvalidInput,
                    format!("invalid bolt11 invoice: {err}"),
                )
            })?;
        Ok(Self { invoice })
    }
}

impl PartialEq for Bolt11Invoice {
    /// Equal when the bolt11 encodings are equal. The in-memory form is not canonical: an
    /// invoice built by a module and the same invoice parsed back from its string differ in
    /// fields BOLT11 does not encode (a route hint's HTLC bounds, for instance), while the
    /// string, which is what a payer receives, is the same.
    fn eq(&self, other: &Self) -> bool {
        self.to_string() == other.to_string()
    }
}

impl Eq for Bolt11Invoice {}

impl core::hash::Hash for Bolt11Invoice {
    fn hash<H>(&self, state: &mut H)
    where
        H: core::hash::Hasher,
    {
        self.to_string().hash(state);
    }
}

#[cfg(test)]
mod tests;
