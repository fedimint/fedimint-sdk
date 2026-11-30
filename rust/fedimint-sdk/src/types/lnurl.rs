//! LNURL-pay identifiers: Lightning Addresses and bech32 `lnurl`s.

use fedimint_core::util::SafeUrl;

use crate::{Error, ErrorCode};

/// Where an LNURL-pay payment is asked for: a Lightning Address (`name@domain`, LUD-16) or a
/// bech32 `lnurl1…` (LUD-01).
///
/// Parsing checks the identifier's form and works out the service URL it names, without
/// contacting anything. [`Lightning::resolve_lnurl`](crate::Lightning::resolve_lnurl) asks that
/// service for its terms.
///
/// `Lnurl` is opaque and round-trips through [`Display`](core::fmt::Display) and
/// [`FromStr`](core::str::FromStr) with a validating parse. `Display` writes the canonical
/// lowercase form, without the surrounding whitespace or `lightning:` scheme the parse accepts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Lnurl {
    /// The identifier as written, lowercased.
    text: String,
    /// The LNURL-pay service it names.
    url: SafeUrl,
}

impl Lnurl {
    /// The URL of the service this identifier names, for the lightning facade's LNURL-pay calls.
    pub(crate) fn url(&self) -> &SafeUrl {
        &self.url
    }
}

impl core::fmt::Display for Lnurl {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.text)
    }
}

impl core::str::FromStr for Lnurl {
    type Err = crate::Error;

    /// Parses a Lightning Address or a bech32 `lnurl`, in any case, ignoring surrounding
    /// whitespace and a `lightning:` URI scheme, as a QR code often carries.
    ///
    /// Returns [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput) for a Lightning
    /// Address with characters LUD-16 does not allow, a string that is not a bech32 `lnurl`,
    /// and an `lnurl` whose URL is neither `https` nor `http` to an onion service, the two
    /// LUD-01 allows.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const SCHEME: &str = "lightning:";
        let s = s.trim();
        let s = match s.get(..SCHEME.len()) {
            Some(scheme) if scheme.eq_ignore_ascii_case(SCHEME) => &s[SCHEME.len()..],
            _ => s,
        };
        // LUD-16 allows only lowercase in the name and DNS names are case-insensitive, so an
        // address typed with a capital is read as the address it can only mean. A bech32 string
        // is either all lowercase or all uppercase, and `parse_lnurl` lowercases it anyway.
        let text = s.to_lowercase();
        let url = if text.contains('@') {
            fedimint_lnurl::parse_address(&text).ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidInput,
                    "not a valid Lightning Address: expected name@domain with the characters \
                     LUD-16 allows",
                )
            })?
        } else {
            fedimint_lnurl::parse_lnurl(&text).ok_or_else(|| {
                Error::new(
                    ErrorCode::InvalidInput,
                    "neither a Lightning Address nor a bech32 lnurl",
                )
            })?
        };
        // `parse_address` only ever builds an https URL; a bech32 `lnurl` can hold anything.
        let url = SafeUrl::parse(&url).map_err(|err| {
            Error::new(
                ErrorCode::InvalidInput,
                format!("the lnurl does not hold a valid URL: {err}"),
            )
        })?;
        let allowed = match url.scheme() {
            "https" => true,
            "http" => url.is_onion_address(),
            _ => false,
        };
        if !allowed {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "an lnurl must use https, or http to an onion service (LUD-01)",
            ));
        }
        Ok(Lnurl { text, url })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LUD-01's own example, the vector `fedimint-lnurl` tests against.
    const LUD01_LNURL: &str = "LNURL1DP68GURN8GHJ7UM9WFMXJCM99E3K7MF0V9CXJ0M385EKVCENXC6R2C35XVUKXEFCV5MKVV34X5EKZD3EV56NYD3HXQURZEPEXEJXXEPNXSCRVWFNV9NXZCN9XQ6XYEFHVGCXXCMYXYMNSERXFQ5FNS";
    const LUD01_URL: &str = "https://service.com/api?q=3fc3645b439ce8e7f2553a69e5267081d96dcd340693afabe04be7b0ccd178df";

    fn parse(s: &str) -> Lnurl {
        s.parse()
            .unwrap_or_else(|err| panic!("{s:?} should parse: {err}"))
    }

    fn rejected(s: &str) -> Error {
        s.parse::<Lnurl>()
            .expect_err(&format!("{s:?} should be rejected"))
    }

    #[test]
    fn an_address_names_its_well_known_lnurlp_url() {
        let lnurl = parse("alice@example.com");
        assert_eq!(
            lnurl.url().as_str(),
            "https://example.com/.well-known/lnurlp/alice"
        );
        assert_eq!(lnurl.to_string(), "alice@example.com");
    }

    #[test]
    fn an_address_is_read_in_any_case_with_a_scheme_and_whitespace() {
        let expected = parse("alice.b+tips@pay.example.com");
        for written in [
            "Alice.B+Tips@Pay.Example.COM",
            "  lightning:alice.b+tips@pay.example.com\n",
            "LIGHTNING:ALICE.B+TIPS@PAY.EXAMPLE.COM",
        ] {
            let lnurl = parse(written);
            assert_eq!(lnurl, expected);
            assert_eq!(lnurl.to_string(), "alice.b+tips@pay.example.com");
            assert_eq!(
                lnurl.url().as_str(),
                "https://pay.example.com/.well-known/lnurlp/alice.b+tips"
            );
        }
    }

    #[test]
    fn a_bech32_lnurl_names_the_url_it_encodes() {
        for written in [
            LUD01_LNURL.to_owned(),
            LUD01_LNURL.to_lowercase(),
            format!("lightning:{LUD01_LNURL}"),
        ] {
            let lnurl = parse(&written);
            assert_eq!(lnurl.url().as_str(), LUD01_URL);
            assert_eq!(lnurl.to_string(), LUD01_LNURL.to_lowercase());
            assert_eq!(parse(&lnurl.to_string()), lnurl);
        }
    }

    #[test]
    fn an_lnurl_must_be_https_or_http_to_an_onion_service() {
        let onion = "http://abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstuv.onion/pay";
        assert_eq!(
            parse(&fedimint_lnurl::encode_lnurl(onion)).url().as_str(),
            onion
        );
        for url in [
            "http://service.com/pay",
            "ftp://service.com/pay",
            "not a url",
        ] {
            let error = rejected(&fedimint_lnurl::encode_lnurl(url));
            assert_eq!(error.code, ErrorCode::InvalidInput, "{url}");
        }
    }

    #[test]
    fn a_malformed_identifier_is_invalid_input() {
        // A one-character change to the LUD-01 vector breaks its checksum.
        let corrupted = LUD01_LNURL.replacen("DP68", "DP69", 1);
        for written in [
            "",
            "alice",
            "@example.com",
            "alice@",
            "alice@@example.com",
            "alice bob@example.com",
            "alice@example.com/evil",
            "alice@evil%2Ecom",
            "alice@example.com\u{3002}evil.com",
            "..@example.com",
            &corrupted,
            // A bolt11 invoice is bech32 too, under another prefix.
            "lnbcrt1u1pj48ugqdq2vdhkven9v5pp5g3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zqsp5242424242424242424242424242424242424242424242424242s9qrsgqcqzys2reg4wsryjt5w8z33ugydecgfmgyvtttwa7e0yzlm803z203j9hqspa4lr6m09cd808xkw9uh4sxc8wf3w6k0gaf5zrqm7zhcxug0vqqpdkpja",
        ] {
            assert_eq!(
                rejected(written).code,
                ErrorCode::InvalidInput,
                "{written:?}"
            );
        }
    }
}
