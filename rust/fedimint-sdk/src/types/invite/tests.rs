use super::*;

/// A real invite code, built once from fixed inputs: the guardian URL
/// `wss://foo.bar`, peer 0, and the upstream dummy federation id. The
/// parse now checks a bech32m checksum, so a placeholder string no longer
/// works here.
const CODE: &str = "fed11qgqpqrnhwden5te0vehk7tnzv9ez7qqpyq4z52329g4z52329g4z52329g4z52329g4z52329g4z52329g4z5wa8phk";
/// The federation id that code invites to: the upstream dummy id, 32 bytes
/// of `0x2a`.
const CODE_FEDERATION_ID: &str = "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a";

#[test]
fn debug_prints_the_marker_and_nothing_else() {
    let invite = CODE.parse::<InviteCode>().expect("a valid invite code");
    let rendered = format!("{invite:?}");
    // Not merely "does not contain the code": the whole rendering is the
    // type name and the redaction marker, so there is nowhere for a
    // prefix, suffix, or truncated fragment of the value to hide.
    assert_eq!(rendered, "InviteCode(<redacted>)");
    assert!(!rendered.contains(CODE));
}

#[test]
fn debug_stays_redacted_when_nested_in_another_value() {
    // The transitive case is the dangerous one: an `InviteCode` inside a
    // struct that derives `Debug` must not print the code just because
    // the outer value was logged.
    let nested = Some(CODE.parse::<InviteCode>().expect("a valid invite code"));
    let rendered = format!("{nested:?}");
    assert_eq!(rendered, "Some(InviteCode(<redacted>))");
    assert!(!rendered.contains(CODE));
}

#[test]
fn an_invite_code_round_trips_through_display_and_from_str() {
    let invite = CODE.parse::<InviteCode>().expect("a valid invite code");
    assert_eq!(invite.to_string(), CODE);
    let padded = format!("  {CODE}\n");
    assert_eq!(padded.parse::<InviteCode>().expect("trimmed"), invite);
    // Bech32m is case-insensitive, and a QR code encoder emits uppercase
    // to stay in alphanumeric mode.
    assert_eq!(
        CODE.to_uppercase()
            .parse::<InviteCode>()
            .expect("uppercase bech32m is valid"),
        invite
    );
}

#[test]
fn federation_id_is_readable_without_a_network_round_trip() {
    let invite = CODE.parse::<InviteCode>().expect("a valid invite code");
    assert_eq!(invite.federation_id().to_string(), CODE_FEDERATION_ID);
    // The same value `FederationPreview::id` reports after a preview, so
    // the two spellings have to agree exactly.
    assert_eq!(
        invite.federation_id(),
        CODE_FEDERATION_ID
            .parse::<FederationId>()
            .expect("a valid federation id")
    );
}

#[test]
fn a_malformed_invite_code_is_invalid_input_and_is_not_echoed() {
    for rejected in [
        "",
        "fed11-invite-code-with-api-secret-0123456789",
        "not an invite code",
    ] {
        let error = rejected
            .parse::<InviteCode>()
            .expect_err("a malformed invite code is rejected");
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
        // A code can embed an api secret, so a rejected one must not reach
        // a log through the error message: the message is fixed, not built
        // from the rejected string.
        assert_eq!(error.message, "invalid invite code");
    }
}
