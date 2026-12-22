use super::*;

#[test]
fn epoch_millis_round_trips_through_from_epoch_millis() {
    let ts = Timestamp::from_epoch_millis(1_700_000_000_000);
    assert_eq!(ts.epoch_millis(), 1_700_000_000_000);
}

#[test]
fn display_format_is_bare_integer() {
    assert_eq!(
        Timestamp::from_epoch_millis(1_700_000_000_000).to_string(),
        "1700000000000"
    );
    assert_eq!(Timestamp::from_epoch_millis(0).to_string(), "0");
}
