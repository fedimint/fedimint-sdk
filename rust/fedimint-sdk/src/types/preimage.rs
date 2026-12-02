//! Lightning payment preimages.

use crate::{Error, ErrorCode};

/// The proof that a lightning payment settled.
///
/// A preimage is the 32-byte value whose hash is the payment hash a bolt11
/// invoice commits to. Releasing it is what settles a lightning payment, so
/// holding it is proof to anyone who has the invoice that that invoice was
/// paid. It is a receipt rather than an identifier, which is why it is a
/// first-class type here and not a loose string: it is the value an
/// application stores, displays, and may later have to show to someone who
/// disputes the payment.
///
/// Like the rest of the crate's string-shaped values it is opaque and has a
/// canonical hex form, round-tripping through
/// [`Display`](core::fmt::Display) and [`FromStr`](core::str::FromStr) with
/// a validating parse. A binding therefore carries it as a plain string:
/// a Swift `String`, a Kotlin `String`, a JavaScript string, without
/// needing hex handling or a length check of its own.
///
/// The SDK normalises this value to one hex form regardless of how a given
/// federation's lightning module reports it internally.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Preimage {
    preimage: [u8; 32],
}

impl Preimage {
    /// Wraps the 32 raw bytes of a preimage.
    ///
    /// Crate-internal: this performs no validation of its own beyond the
    /// length the type enforces, so it is not part of the public API. Parsing
    /// belongs in [`FromStr`](core::str::FromStr), which is the only way a
    /// caller outside this crate can build one.
    pub(crate) fn from_bytes(bytes: [u8; 32]) -> Self {
        Self { preimage: bytes }
    }
}

impl core::fmt::Display for Preimage {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The same forward-order lowercase hex formatter fedimint uses for its
        // own ids (fedimint-core/src/lib.rs:644-657), so a preimage
        // reads the same here as it does in a fedimint log line.
        fedimint_core::format_hex(&self.preimage, f)
    }
}

impl core::str::FromStr for Preimage {
    type Err = crate::Error;

    /// Parses a preimage from its canonical hex form. Returns
    /// [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput) for a
    /// malformed value.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `hex` 0.4.3 through fedimint's re-export, the same decoder upstream uses for its own
        // preimage parsing. Decoding into `[u8; 32]` is what enforces the length. The message
        // below is fixed rather than built from `err`: `hex` 0.4.3's `InvalidHexCharacter`
        // display echoes the offending character from the input back into the message, which
        // a fixed message avoids repeating.
        let bytes: [u8; 32] = fedimint_core::hex::FromHex::from_hex(s.trim()).map_err(|_err| {
            Error::new(
                ErrorCode::InvalidInput,
                "invalid preimage: expected 64 hex characters",
            )
        })?;
        Ok(Self { preimage: bytes })
    }
}

#[cfg(test)]
mod tests;
