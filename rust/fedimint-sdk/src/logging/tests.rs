use super::chunks;

#[test]
fn chunks_respect_the_limit_and_character_boundaries() {
    // 'é' is two bytes, so a 3-byte limit has to stop before splitting one.
    let pieces: Vec<&str> = chunks("aéé", 3).collect();
    assert_eq!(pieces, ["aé", "é"]);
    assert!(pieces.iter().all(|piece| piece.len() <= 3));
}

#[test]
fn chunks_of_nothing_is_nothing() {
    assert_eq!(chunks("", 10).count(), 0);
}

#[test]
fn a_limit_smaller_than_a_character_still_makes_progress() {
    // '€' is three bytes; with a limit of one it must still be emitted
    // whole rather than looping on an empty chunk.
    let pieces: Vec<&str> = chunks("€€", 1).collect();
    assert_eq!(pieces, ["€", "€"]);
}
