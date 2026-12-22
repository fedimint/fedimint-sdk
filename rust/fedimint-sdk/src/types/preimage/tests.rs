use super::*;

const ZEROS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[test]
fn a_preimage_round_trips_through_display_and_from_str() {
    let preimage = ZEROS.parse::<Preimage>().expect("a valid preimage");
    assert_eq!(preimage.to_string(), ZEROS);
    assert_eq!(preimage, Preimage::from_bytes([0; 32]));
}

#[test]
fn display_normalises_to_one_lowercase_hex_form() {
    // The type promises one hex form regardless of how a module reported
    // the value, so an uppercase input has to come back lowercased.
    let mixed = "00112233445566778899AABBCCDDEEFF00112233445566778899aabbccddeeff";
    let preimage = mixed.parse::<Preimage>().expect("uppercase hex is valid");
    assert_eq!(
        preimage.to_string(),
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"
    );
}

#[test]
fn bytes_and_hex_reach_the_same_value() {
    // v1's lightning module reports a hex string and lnv2 reports raw
    // bytes; both have to land on one value.
    let bytes = [0x11u8; 32];
    assert_eq!(
        Preimage::from_bytes(bytes),
        "11".repeat(32).parse::<Preimage>().expect("valid")
    );
}

#[test]
fn parsing_ignores_surrounding_whitespace() {
    let padded = format!("  {ZEROS}\n");
    assert_eq!(
        padded.parse::<Preimage>().expect("trimmed").to_string(),
        ZEROS
    );
}

#[test]
fn a_malformed_preimage_is_invalid_input() {
    // A preimage is exactly 32 bytes, so a short or odd-length string is
    // not merely unusual, it is a different kind of value.
    let not_hex = "zz".repeat(32);
    let too_short = "00".repeat(31);
    for rejected in ["", "00", not_hex.as_str(), too_short.as_str()] {
        let error = rejected
            .parse::<Preimage>()
            .expect_err("a malformed preimage is rejected");
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
    }
}
