use super::*;

/// A real out-of-band ecash token worth 1 satoshi, built once from the
/// single spendable-note vector in `fedimint-mint-client`'s own tests and
/// the upstream dummy federation id. The parse validates a consensus
/// encoding, so a stand-in string no longer works here.
const TOKEN: &str = "AgEEKioqKgBVAf0D6AGl3T66ytG8SL2HGO7VqNodaPkTI77yhIrE-i5vju1xDzF4_UrvBHzCNOaxEnCG8zzECLOYGHgdlSFHU2DeayBfMyjkkKbZnV4lU6RVMgfIvQ==";

#[cfg(feature = "v1-modules")]
#[test]
fn debug_prints_the_marker_and_nothing_else() {
    let notes = TOKEN.parse::<Notes>().expect("a valid ecash token");
    let rendered = format!("{notes:?}");
    // Not merely "does not contain the token": the whole rendering is
    // the type name and the redaction marker, so there is nowhere for a
    // prefix, suffix, or truncated fragment of the value to hide.
    assert_eq!(rendered, "Notes(<redacted>)");
    assert!(!rendered.contains(TOKEN));
}

#[cfg(feature = "v1-modules")]
#[test]
fn debug_stays_redacted_when_nested_in_another_value() {
    // The transitive case is the dangerous one: a `Notes` inside a struct
    // that derives `Debug` (`EcashSend` does) must not print the token
    // just because the outer value was logged.
    let nested = Some(TOKEN.parse::<Notes>().expect("a valid ecash token"));
    let rendered = format!("{nested:?}");
    assert_eq!(rendered, "Some(Notes(<redacted>))");
    assert!(!rendered.contains(TOKEN));
}

#[test]
fn debug_stays_redacted_for_mintv2_notes() {
    // Every build reads mintv2 notes, so their redaction is tested in every build.
    let ecash = ECash::new(fedimint_core::config::FederationId::dummy(), vec![]);
    let notes = Notes::from_mintv2(ecash);
    let encoded = notes.to_string();
    let rendered = format!("{:?}", Some(notes));
    assert_eq!(rendered, "Some(Notes(<redacted>))");
    assert!(!rendered.contains(&encoded));
}

#[cfg(feature = "v1-modules")]
#[test]
fn notes_round_trip_through_display_and_from_str() {
    let notes = TOKEN.parse::<Notes>().expect("a valid ecash token");
    assert_eq!(notes.to_string(), TOKEN);
}

#[cfg(feature = "v1-modules")]
#[test]
fn parsing_tolerates_a_wrapped_token() {
    // A token copied out of an email or a chat message arrives with line
    // breaks in it, and it is still the same money.
    let wrapped = TOKEN
        .chars()
        .collect::<Vec<_>>()
        .chunks(20)
        .map(|chunk| chunk.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        wrapped.parse::<Notes>().expect("a wrapped token"),
        TOKEN.parse::<Notes>().expect("a valid ecash token")
    );
}

#[test]
fn parsing_trims_a_mintv2_token_and_displays_it_canonically() {
    let encoded = fedimint_core::base32::encode_prefixed(
        fedimint_core::base32::FEDIMINT_PREFIX,
        &ECash::new(fedimint_core::config::FederationId::dummy(), vec![]),
    );
    let padded = format!("  {encoded}\n");
    let notes = padded.parse::<Notes>().expect("a padded mintv2 token");
    assert!(notes.as_mintv2().is_some());
    assert_eq!(notes.to_string(), encoded);
    assert_eq!(
        notes,
        encoded.parse::<Notes>().expect("a valid mintv2 token")
    );
}

#[test]
fn parsing_tolerates_a_wrapped_mintv2_token() {
    let encoded = fedimint_core::base32::encode_prefixed(
        fedimint_core::base32::FEDIMINT_PREFIX,
        &ECash::new(fedimint_core::config::FederationId::dummy(), vec![]),
    );
    let (head, tail) = encoded.split_at(encoded.len() / 2);
    let wrapped = format!("{head}\r\n {tail}");
    let notes = wrapped.parse::<Notes>().expect("a wrapped mintv2 token");
    assert_eq!(notes.to_string(), encoded);
}

#[test]
fn parsing_an_uppercase_mintv2_token_stores_the_canonical_one() {
    let encoded = fedimint_core::base32::encode_prefixed(
        fedimint_core::base32::FEDIMINT_PREFIX,
        &ECash::new(fedimint_core::config::FederationId::dummy(), vec![]),
    );
    let notes = encoded
        .to_uppercase()
        .parse::<Notes>()
        .expect("an uppercase mintv2 token");
    assert_eq!(notes.to_string(), encoded);
    assert_eq!(
        notes,
        encoded.parse::<Notes>().expect("a valid mintv2 token")
    );
}

#[cfg(feature = "v1-modules")]
#[test]
fn value_is_read_out_of_the_notes_themselves() {
    let notes = TOKEN.parse::<Notes>().expect("a valid ecash token");
    assert_eq!(notes.value(), Amount::from_msats(1_000));
}

#[cfg(feature = "v1-modules")]
#[test]
fn federation_id_prefix_names_the_issuing_federation() {
    let notes = TOKEN.parse::<Notes>().expect("a valid ecash token");
    assert_eq!(notes.federation_id_prefix(), "2a2a2a2a");
}

#[cfg(feature = "v1-modules")]
#[test]
fn equal_notes_hash_equally() {
    use std::collections::HashSet;

    let notes = TOKEN.parse::<Notes>().expect("a valid ecash token");
    let same = TOKEN.parse::<Notes>().expect("a valid ecash token");
    // `OOBNotes` is not `Hash` upstream, so this type writes its own; the
    // law that matters is that equal values hash equally.
    let mut set = HashSet::new();
    set.insert(notes);
    assert!(set.contains(&same));
}

#[test]
fn a_malformed_token_is_invalid_input_and_is_not_echoed() {
    for rejected in ["", "notes-secret-bearer-value-0123456789", "not a token"] {
        let error = rejected
            .parse::<Notes>()
            .expect_err("a malformed token is rejected");
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
        // The value is the money: a rejected token must not reach a log
        // through the error message: the message is fixed, not built from
        // the rejected string.
        #[cfg(feature = "v1-modules")]
        assert_eq!(error.message, "invalid ecash notes");
        #[cfg(not(feature = "v1-modules"))]
        assert_eq!(
            error.message,
            "invalid ecash notes, or v1 notes, which this build does not read"
        );
    }
}

#[cfg(not(feature = "v1-modules"))]
#[test]
fn a_v1_token_is_refused_without_the_v1_modules() {
    let error = Notes::parse(TOKEN.to_owned()).expect_err("a v1 token is refused");
    assert_eq!(error.code, crate::ErrorCode::InvalidInput);
    assert!(error.message.contains("v1 notes"), "{}", error.message);
    assert!(!error.message.contains(TOKEN));
}

/// An invite to the upstream dummy federation, the same code the invite tests use.
const INVITE: &str = "fed11qgqpqrnhwden5te0vehk7tnzv9ez7qqpyq4z52329g4z52329g4z52329g4z52329g4z52329g4z52329g4z5wa8phk";
/// The id of that federation: 32 bytes of `0x2a`.
const INVITE_FEDERATION_ID: &str =
    "2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a2a";

fn upstream_invite() -> fedimint_core::invite_code::InviteCode {
    INVITE.parse().expect("a valid invite code")
}

#[cfg(feature = "v1-modules")]
#[test]
fn a_v1_token_without_an_invite_names_no_federation_or_invite() {
    let notes = TOKEN.parse::<Notes>().expect("a valid ecash token");
    assert!(notes.federation_id().is_none());
    assert!(notes.invite_code().is_none());
}

#[cfg(feature = "v1-modules")]
#[test]
fn a_v1_token_with_an_invite_names_its_federation_and_invite() {
    let token = TOKEN.parse::<OOBNotes>().expect("a valid ecash token");
    let with_invite = OOBNotes::new_with_invite(token.notes().clone(), &upstream_invite());
    let notes = Notes::from_upstream(with_invite);
    let federation_id = notes
        .federation_id()
        .expect("the token names its federation");
    assert_eq!(federation_id.to_string(), INVITE_FEDERATION_ID);
    let invite = notes.invite_code().expect("the token carries an invite");
    assert_eq!(invite.display(), INVITE);
}

#[test]
fn a_mintv2_token_without_an_invite_still_names_its_federation() {
    let ecash = ECash::new(fedimint_core::config::FederationId::dummy(), vec![]);
    let notes = Notes::from_mintv2(ecash);
    let federation_id = notes
        .federation_id()
        .expect("the token names its federation");
    assert_eq!(federation_id.to_string(), INVITE_FEDERATION_ID);
    assert!(notes.invite_code().is_none());
}

#[test]
fn a_mintv2_token_with_an_invite_names_its_federation_and_invite() {
    let ecash = ECash::new_with_invite(vec![], &upstream_invite());
    let notes = Notes::from_mintv2(ecash);
    let federation_id = notes
        .federation_id()
        .expect("the token names its federation");
    assert_eq!(federation_id.to_string(), INVITE_FEDERATION_ID);
    let invite = notes.invite_code().expect("the token carries an invite");
    assert_eq!(invite.display(), INVITE);
}

#[cfg(feature = "v1-modules")]
#[test]
fn v1_notes_accessors() {
    let notes = TOKEN.parse::<Notes>().expect("a valid ecash token");
    assert!(notes.as_upstream().is_some());
    assert!(notes.to_upstream().is_some());
    assert!(notes.as_mintv2().is_none());
    assert!(notes.to_mintv2().is_none());
}

#[test]
fn mintv2_notes_accessors() {
    let federation_id = fedimint_core::config::FederationId::dummy();
    let ecash = fedimint_mintv2_client::ECash::new(federation_id, vec![]);
    let encoded =
        fedimint_core::base32::encode_prefixed(fedimint_core::base32::FEDIMINT_PREFIX, &ecash);
    let notes = Notes::from_mintv2(ecash);
    #[cfg(feature = "v1-modules")]
    assert!(notes.as_upstream().is_none());
    #[cfg(feature = "v1-modules")]
    assert!(notes.to_upstream().is_none());
    assert!(notes.as_mintv2().is_some());
    assert!(notes.to_mintv2().is_some());
    assert_eq!(notes.to_string(), encoded);
    assert_eq!(
        notes.federation_id_prefix(),
        federation_id.to_prefix().to_string()
    );
}

/// A mintv2 note of the given denomination. The signature is the BLS12-381 G1
/// generator, a valid curve point that no federation signed: parsing does not
/// check signatures, so a forged note decodes like a real one.
fn forged_mintv2_note(denomination: u8) -> fedimint_mintv2_client::SpendableNote {
    use fedimint_core::encoding::Decodable;
    use fedimint_core::module::registry::ModuleDecoderRegistry;
    use fedimint_core::secp256k1::{Keypair, SECP256K1};

    const G1_GENERATOR: &str = "97f1d3a73197d7942695638c4fa9ac0fc3688c4f9774b905a14e3a3f171bac586c55e83ff97a1aeffb3af00adb22c6bb";
    let signature_bytes: Vec<u8> = (0..G1_GENERATOR.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&G1_GENERATOR[i..i + 2], 16).expect("hex"))
        .collect();

    fedimint_mintv2_client::SpendableNote {
        denomination: fedimint_mintv2_common::Denomination(denomination),
        keypair: Keypair::from_seckey_slice(SECP256K1, &[1; 32]).expect("a valid secret key"),
        signature: Decodable::consensus_decode_whole(
            &signature_bytes,
            &ModuleDecoderRegistry::default(),
        )
        .expect("the G1 generator decodes as a signature"),
    }
}

fn mintv2_token(notes: Vec<fedimint_mintv2_client::SpendableNote>) -> String {
    fedimint_core::base32::encode_prefixed(
        fedimint_core::base32::FEDIMINT_PREFIX,
        &ECash::new(fedimint_core::config::FederationId::dummy(), notes),
    )
}

#[test]
fn a_mintv2_token_whose_value_fits_parses_and_reports_it() {
    let token = mintv2_token(vec![forged_mintv2_note(10), forged_mintv2_note(3)]);
    let notes = token.parse::<Notes>().expect("a well-formed mintv2 token");
    assert_eq!(notes.value(), Amount::from_msats(1_024 + 8));
}

#[test]
fn a_mintv2_token_with_a_denomination_past_u64_is_invalid_input() {
    // 2^64 msat is not an amount, so no federation issues this denomination.
    // Reading the value of such a token used to overflow the shift.
    let token = mintv2_token(vec![forged_mintv2_note(64)]);
    let error = token
        .parse::<Notes>()
        .expect_err("a denomination past u64 is rejected");
    assert_eq!(error.code, crate::ErrorCode::InvalidInput);
}

#[test]
fn a_mintv2_token_whose_total_overflows_u64_is_invalid_input() {
    // Each note fits in a u64 on its own, but their sum does not.
    let token = mintv2_token(vec![forged_mintv2_note(63), forged_mintv2_note(63)]);
    let error = token
        .parse::<Notes>()
        .expect_err("a total past u64 is rejected");
    assert_eq!(error.code, crate::ErrorCode::InvalidInput);
}

#[cfg(feature = "v1-modules")]
#[test]
fn a_v1_token_whose_total_overflows_u64_is_invalid_input() {
    use fedimint_core::TieredMulti;

    // The fixture's one note, placed twice in a tier no federation has, so the
    // declared total is past u64.
    let real = TOKEN.parse::<OOBNotes>().expect("a valid ecash token");
    let (_, note) = real.notes().iter_items().next().expect("one note");
    let tier = fedimint_core::Amount::from_msats(u64::MAX / 2 + 1);
    let forged = OOBNotes::new(
        real.federation_id_prefix(),
        TieredMulti::new([(tier, vec![*note, *note])].into()),
    );
    let error = forged
        .to_string()
        .parse::<Notes>()
        .expect_err("a total past u64 is rejected");
    assert_eq!(error.code, crate::ErrorCode::InvalidInput);
}
