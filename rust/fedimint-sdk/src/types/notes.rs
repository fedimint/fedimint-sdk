//! Out-of-band ecash notes.

use core::hash::{Hash, Hasher};

#[cfg(feature = "v1-modules")]
use fedimint_core::encoding::Encodable;
#[cfg(feature = "v1-modules")]
use fedimint_mint_client::OOBNotes;
use fedimint_mintv2_client::ECash;

use super::{Amount, FederationId, InviteCode};
use crate::{Error, ErrorCode};

/// An out-of-band ecash token string, handed from a sender to a receiver
/// outside the federation (over a message, a QR code, a file).
///
/// `Notes` bundles one or more signed ecash tokens together with enough
/// federation context for a receiver to redeem them. It is opaque: callers
/// treat it as a value to display, copy, transmit, and hand to a receive
/// call, not as something to parse apart. It round-trips through
/// [`Display`](core::fmt::Display) and [`FromStr`](core::str::FromStr) with a
/// validating parse.
///
/// Notes obtained from a sender should be redeemed promptly: unredeemed
/// notes that a sender created are subject to that sender's automatic
/// reclaim policy, after which they stop being redeemable.
///
/// # `Display` prints the notes, `Debug` never does
///
/// This value **is** the money: anyone holding the string can redeem it, so
/// it is a bearer instrument in exactly the way a banknote is.
/// [`Display`](core::fmt::Display) prints the notes and is the deliberate,
/// visible way to get the value out. [`Debug`] is redacted instead, because
/// it is what logging, crash reporters and `assert!` failures reach for, and
/// a struct holding a `Notes` (such as [`EcashSend`](crate::EcashSend))
/// would otherwise print the token merely by being logged.
// Crosses a UniFFI boundary as an opaque object, not a bare `String`, for the
// same reason `Debug` is redacted: a generated Kotlin/Swift record prints every
// field in its automatic `toString`, so a string would put the token into any
// log line that mentions the record holding it. As an object it prints as a
// handle, and the token comes out only through `display()`, as an
// `InviteCode`'s does. Records that hold notes cross through `Arc<Notes>`
// projections (see `ffi/ecash.rs`). Behind the `uniffi` feature.
#[derive(Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct Notes {
    notes: NotesInner,
}

#[derive(Clone)]
enum NotesInner {
    #[cfg(feature = "v1-modules")]
    V1(OOBNotes),
    V2 {
        ecash: ECash,
        encoded: String,
    },
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl Notes {
    /// Returns the total value carried by these notes.
    ///
    /// This reads the value encoded in the notes themselves and does not
    /// contact the federation, so it does not confirm the notes are still
    /// redeemable (they could already have been spent or reclaimed), only
    /// a receive call does that.
    pub fn value(&self) -> Amount {
        match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(notes) => Amount::from_msats(notes.total_amount().msats),
            NotesInner::V2 { ecash, .. } => Amount::from_msats(ecash.amount().msats),
        }
    }

    /// Parses and validates ecash notes from their string form.
    ///
    /// Whitespace anywhere in the input is ignored, so a token wrapped across
    /// lines still parses, and a mintv2 token is accepted in any case. The
    /// result stores the canonical token: [`Notes::display`] returns that,
    /// not the input as written.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for a malformed value.
    // A build without the `v1-modules` feature reads mintv2 notes only, and refuses a v1 token as
    // InvalidInput too. Not in the doc comment: the bindings carry it, and it would differ by
    // build.
    #[cfg_attr(feature = "uniffi", uniffi::constructor)]
    pub fn parse(notes: String) -> crate::Result<Notes> {
        notes.parse()
    }

    /// The notes in their canonical string form, for handing to the receiver.
    ///
    /// This is the deliberate way to get the token out; see the type-level
    /// documentation for why [`Debug`] is not.
    pub fn display(&self) -> String {
        self.to_string()
    }

    /// An unverified federation ID hint from the token, if present.
    ///
    /// Reads token metadata without contacting a federation or verifying the
    /// issuer. For v1 notes, no full ID is available without an extractable
    /// invite. For mintv2 notes, no ID is available if the mint ID field is absent.
    /// The mintv2 ID and invite ID can disagree. If they do, do not present
    /// either as the verified issuer.
    pub fn federation_id(&self) -> Option<FederationId> {
        let id = match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(notes) => notes.federation_invite()?.federation_id(),
            NotesInner::V2 { ecash, .. } => ecash.mint()?,
        };
        Some(FederationId::from_upstream(id))
    }
}

impl Notes {
    /// Wraps already-parsed out-of-band ecash notes.
    ///
    /// Crate-internal: this performs no validation of its own, so it is not
    /// part of the public API. Validation belongs in
    /// [`FromStr`](core::str::FromStr), which is the only way a caller
    /// outside this crate can build one.
    #[cfg(feature = "v1-modules")]
    pub(crate) fn from_upstream(notes: OOBNotes) -> Self {
        Self {
            notes: NotesInner::V1(notes),
        }
    }

    /// Wraps already-decoded mintv2 out-of-band ecash notes, storing their
    /// canonical encoding so the token always matches `ecash`.
    pub(crate) fn from_mintv2(ecash: ECash) -> Self {
        let encoded =
            fedimint_core::base32::encode_prefixed(fedimint_core::base32::FEDIMINT_PREFIX, &ecash);
        Self {
            notes: NotesInner::V2 { ecash, encoded },
        }
    }

    /// The hex prefix of the id of the federation that issued these notes.
    ///
    /// Crate-internal: this is what the ecash facade matches a token against a
    /// joined federation with, before it tries to redeem anything. Eight
    /// lowercase hex characters, the upstream `FederationIdPrefix` form.
    pub(crate) fn federation_id_prefix(&self) -> String {
        match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(notes) => notes.federation_id_prefix().to_string(),
            NotesInner::V2 { ecash, .. } => {
                if let Some(mint) = ecash.mint() {
                    mint.to_prefix().to_string()
                } else {
                    String::new()
                }
            }
        }
    }

    /// An unverified invite hint extracted from the token, if available.
    ///
    /// Reads token metadata without contacting a federation or verifying the
    /// issuer. An invite field may exist without usable peer endpoints, so an
    /// invite may not be available. The invite’s federation ID can conflict with
    /// the mintv2 ID from [`Notes::federation_id`]. If they disagree, do not present either as the
    /// verified issuer. [`Sdk::preview`](crate::Sdk::preview) contacts the
    /// invite’s guardians and checks their configuration, but does not prove
    /// they issued these notes. The invite can contain an API secret; protect it
    /// like the notes.
    pub fn invite_code(&self) -> Option<InviteCode> {
        let code = match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(notes) => notes.federation_invite(),
            NotesInner::V2 { ecash, .. } => ecash.federation_invite(),
        }?;
        Some(InviteCode::from_upstream(code))
    }

    /// Returns a clone of the underlying upstream `OOBNotes` if this is a v1 token.
    #[cfg(feature = "v1-modules")]
    pub(crate) fn to_upstream(&self) -> Option<OOBNotes> {
        match &self.notes {
            NotesInner::V1(notes) => Some(notes.clone()),
            NotesInner::V2 { .. } => None,
        }
    }

    /// Borrows the underlying upstream `OOBNotes` if this is a v1 token.
    #[cfg(feature = "v1-modules")]
    pub(crate) fn as_upstream(&self) -> Option<&OOBNotes> {
        match &self.notes {
            NotesInner::V1(notes) => Some(notes),
            NotesInner::V2 { .. } => None,
        }
    }

    /// Returns a clone of the underlying mintv2 `ECash` if this is a v2 token.
    pub(crate) fn to_mintv2(&self) -> Option<ECash> {
        match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(_) => None,
            NotesInner::V2 { ecash, .. } => Some(ecash.clone()),
        }
    }

    /// Borrows the underlying mintv2 `ECash` if this is a v2 token.
    pub(crate) fn as_mintv2(&self) -> Option<&ECash> {
        match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(_) => None,
            NotesInner::V2 { ecash, .. } => Some(ecash),
        }
    }
}

impl PartialEq for Notes {
    fn eq(&self, other: &Self) -> bool {
        match (&self.notes, &other.notes) {
            #[cfg(feature = "v1-modules")]
            (NotesInner::V1(a), NotesInner::V1(b)) => a == b,
            (NotesInner::V2 { encoded: a, .. }, NotesInner::V2 { encoded: b, .. }) => a == b,
            #[cfg(feature = "v1-modules")]
            _ => false,
        }
    }
}

impl Eq for Notes {}

impl Hash for Notes {
    fn hash<H>(&self, state: &mut H)
    where
        H: Hasher,
    {
        match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(notes) => {
                0u8.hash(state);
                notes.consensus_encode_to_vec().hash(state);
            }
            NotesInner::V2 { encoded, .. } => {
                1u8.hash(state);
                encoded.hash(state);
            }
        }
    }
}

impl core::fmt::Debug for Notes {
    /// Prints `Notes(<redacted>)`: the type name and nothing else, never the
    /// token. The value is still reachable, deliberately and visibly,
    /// through [`Display`](core::fmt::Display).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Notes(<redacted>)")
    }
}

impl core::fmt::Display for Notes {
    /// Writes the ecash token itself, in its canonical string form. This is
    /// the deliberate way to get the value out; see the type-level
    /// documentation for why [`Debug`] is not.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(notes) => core::fmt::Display::fmt(notes, f),
            NotesInner::V2 { encoded, .. } => f.write_str(encoded),
        }
    }
}

impl Notes {
    /// The total value the notes declare, or `None` if it does not fit in a
    /// `u64` of msats.
    ///
    /// A token is untrusted input and its denominations are not checked
    /// against any federation when it is parsed, so the plain sums in
    /// [`Notes::value`] could overflow on a crafted one.
    fn checked_value(&self) -> Option<Amount> {
        let msats = match &self.notes {
            #[cfg(feature = "v1-modules")]
            NotesInner::V1(notes) => {
                notes
                    .notes()
                    .iter()
                    .try_fold(0u64, |total, (tier, notes)| {
                        total.checked_add(tier.msats.checked_mul(u64::try_from(notes.len()).ok()?)?)
                    })?
            }
            NotesInner::V2 { ecash, .. } => {
                ecash.notes().iter().try_fold(0u64, |total, note| {
                    total.checked_add(1u64.checked_shl(u32::from(note.denomination.0))?)
                })?
            }
        };
        Some(Amount::from_msats(msats))
    }

    /// Refuses notes whose declared value is not an amount, so that
    /// [`Notes::value`] and everything downstream of it (the fee quote of a
    /// receive) only ever see a value that fits.
    fn with_representable_value(self) -> crate::Result<Self> {
        if self.checked_value().is_none() {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "the value of these ecash notes does not fit in an amount",
            ));
        }
        Ok(self)
    }
}

impl core::str::FromStr for Notes {
    type Err = crate::Error;

    /// Parses ecash notes from their string form, ignoring whitespace and,
    /// for a mintv2 token, case (see [`Notes::parse`]). Returns
    /// [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput) for a
    /// malformed value.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        #[cfg(feature = "v1-modules")]
        if let Ok(notes) = s.parse::<OOBNotes>() {
            return Self {
                notes: NotesInner::V1(notes),
            }
            .with_representable_value();
        }
        // Upstream `OOBNotes` drops all whitespace, so a token wrapped by a
        // chat or email client still parses; `decode_prefixed` does not, so
        // this does the same. `from_mintv2` re-encodes the decoded notes, so
        // `Display` and equality do not depend on how the input was written.
        let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if let Ok(ecash) = fedimint_core::base32::decode_prefixed::<ECash>(
            fedimint_core::base32::FEDIMINT_PREFIX,
            &compact,
        ) {
            return Self::from_mintv2(ecash).with_representable_value();
        }
        // Without the v1 modules a v1 token is refused here too. A malformed token cannot be told
        // from one without them, so the message names both.
        let message = if cfg!(feature = "v1-modules") {
            "invalid ecash notes"
        } else {
            "invalid ecash notes, or v1 notes, which this build does not read"
        };
        Err(Error::new(ErrorCode::InvalidInput, message))
    }
}

#[cfg(test)]
mod tests;
