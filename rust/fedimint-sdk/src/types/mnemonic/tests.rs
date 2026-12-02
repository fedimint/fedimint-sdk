use super::*;

/// The canonical all-zero-entropy BIP-39 phrase.
const PHRASE: &str = "abandon abandon abandon abandon abandon abandon abandon abandon \
                          abandon abandon abandon about";

#[test]
fn a_phrase_parses_and_its_words_come_back_in_order() {
    let mnemonic = PHRASE.parse::<Mnemonic>().expect("a valid phrase");
    assert_eq!(mnemonic.words().len(), 12);
    assert_eq!(mnemonic.words().join(" "), PHRASE);
}

#[test]
fn parsing_is_forgiving_about_case_and_whitespace() {
    // A phrase restored from a paper backup arrives capitalised, with
    // stray spaces, or with a line break in the middle of it, and it is
    // still the same seed.
    let messy = "  ABANDON abandon  Abandon\nabandon abandon abandon abandon abandon \
                     abandon abandon   abandon ABOUT  ";
    assert_eq!(
        messy.parse::<Mnemonic>().expect("normalised").words(),
        PHRASE.parse::<Mnemonic>().expect("a valid phrase").words()
    );
}

#[test]
fn every_bip39_word_count_is_accepted() {
    // 15, 18, 21 and 24 words are valid BIP-39 phrases even though this
    // crate only generates 12, and a seed restored from another wallet may
    // well be one of them.
    let twenty_four = "abandon abandon abandon abandon abandon abandon abandon abandon \
                           abandon abandon abandon abandon abandon abandon abandon abandon \
                           abandon abandon abandon abandon abandon abandon abandon art";
    assert_eq!(
        twenty_four
            .parse::<Mnemonic>()
            .expect("a valid 24-word phrase")
            .words()
            .len(),
        24
    );
}

#[test]
fn a_malformed_phrase_is_invalid_input_and_is_not_echoed() {
    let bad_checksum = "abandon abandon abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon abandon";
    let wrong_count = "abandon abandon about";
    let unknown_word = "abandon abandon abandon abandon abandon abandon abandon abandon \
                            abandon abandon abandon zzzzzz";
    for rejected in [
        bad_checksum,
        wrong_count,
        unknown_word,
        "",
        "not a mnemonic",
    ] {
        let Err(error) = rejected.parse::<Mnemonic>() else {
            panic!("a malformed phrase is rejected");
        };
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
        // The phrase is the root secret: nothing derived from a rejected
        // one may reach a log through the error message.
        assert!(
            !error.message.contains("abandon"),
            "the rejected phrase must not appear in the message"
        );
    }
}

#[test]
fn generate_produces_a_fresh_twelve_word_phrase() {
    let first = Mnemonic::generate().expect("the platform has a random source");
    assert_eq!(first.words().len(), 12);
    // Every word is a real wordlist entry, which is what re-parsing the
    // phrase proves.
    let round_tripped = first
        .words()
        .join(" ")
        .parse::<Mnemonic>()
        .expect("a generated phrase parses");
    assert_eq!(round_tripped.words(), first.words());
    let second = Mnemonic::generate().expect("the platform has a random source");
    assert_ne!(
        first.words(),
        second.words(),
        "two generated seeds must not be the same seed"
    );
}
