use super::*;

#[test]
fn from_sats_overflow_returns_none() {
    assert_eq!(Amount::from_sats(u64::MAX), None);
    assert!(Amount::from_sats(1_000_000).is_some());
}

#[test]
fn msats_round_trips_through_from_msats() {
    let a = Amount::from_msats(1_234_567);
    assert_eq!(a.msats(), 1_234_567);
}

#[test]
fn sats_floor_truncates_sub_satoshi_remainder() {
    let a = Amount::from_msats(1_999);
    assert_eq!(a.sats_floor(), Sats::from_sats(1));
    let a = Amount::from_msats(2_000);
    assert_eq!(a.sats_floor(), Sats::from_sats(2));
}

#[test]
fn to_sats_exact_is_none_on_remainder_and_some_on_exact() {
    assert_eq!(Amount::from_msats(1_999).to_sats_exact(), None);
    assert_eq!(
        Amount::from_msats(2_000).to_sats_exact(),
        Some(Sats::from_sats(2))
    );
}

#[test]
fn checked_add_overflows_to_none() {
    let a = Amount::from_msats(u64::MAX);
    let b = Amount::from_msats(1);
    assert_eq!(a.checked_add(b), None);
    assert_eq!(
        Amount::from_msats(1).checked_add(Amount::from_msats(2)),
        Some(Amount::from_msats(3))
    );
}

#[test]
fn checked_sub_underflows_to_none() {
    let a = Amount::from_msats(1);
    let b = Amount::from_msats(2);
    assert_eq!(a.checked_sub(b), None);
    assert_eq!(
        Amount::from_msats(5).checked_sub(Amount::from_msats(2)),
        Some(Amount::from_msats(3))
    );
}

#[test]
fn sats_to_amount_overflows_to_none() {
    assert_eq!(Sats::from_sats(u64::MAX).to_amount(), None);
    assert_eq!(
        Sats::from_sats(3).to_amount(),
        Some(Amount::from_msats(3_000))
    );
}

#[test]
fn sats_checked_add_overflows_to_none() {
    let a = Sats::from_sats(u64::MAX);
    let b = Sats::from_sats(1);
    assert_eq!(a.checked_add(b), None);
    assert_eq!(
        Sats::from_sats(1).checked_add(Sats::from_sats(2)),
        Some(Sats::from_sats(3))
    );
}

#[test]
fn sats_checked_sub_underflows_to_none() {
    let a = Sats::from_sats(1);
    let b = Sats::from_sats(2);
    assert_eq!(a.checked_sub(b), None);
    assert_eq!(
        Sats::from_sats(5).checked_sub(Sats::from_sats(2)),
        Some(Sats::from_sats(3))
    );
}

#[test]
fn amount_display_format() {
    assert_eq!(Amount::from_msats(1500).to_string(), "1500 msat");
}

#[test]
fn sats_display_format() {
    assert_eq!(Sats::from_sats(25_000).to_string(), "25000 sat");
}

#[test]
fn amount_parses_its_own_display_form() {
    assert_eq!(
        "1500 msat".parse::<Amount>().expect("the display form"),
        Amount::from_msats(1_500)
    );
    // Round-tripping the documented form is the whole contract.
    let amount = Amount::from_msats(1_234_567);
    assert_eq!(
        amount.to_string().parse::<Amount>().expect("round trip"),
        amount
    );
    // Surrounding whitespace is ignored, because a value pasted out of a
    // log or a text field routinely carries some.
    assert_eq!(
        "  0 msat\n".parse::<Amount>().expect("trimmed"),
        Amount::from_msats(0)
    );
}

#[test]
fn amount_rejects_anything_but_its_display_form() {
    // A bare number is the dangerous one: it looks like it should work and
    // there is no unit to disagree about, so accepting it would invite a
    // caller to hand over satoshis and get millisatoshis.
    for rejected in [
        "1500",
        "1500 sat",
        "1500msat",
        "1500  msat",
        "1.5 msat",
        "+1500 msat",
        "-1 msat",
        " msat",
        "",
        "18446744073709551616 msat",
    ] {
        let error = rejected
            .parse::<Amount>()
            .expect_err("only the display form parses");
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
    }
}

#[test]
fn sats_parses_its_own_display_form() {
    assert_eq!(
        "25000 sat".parse::<Sats>().expect("the display form"),
        Sats::from_sats(25_000)
    );
    let sats = Sats::from_sats(21_000_000);
    assert_eq!(sats.to_string().parse::<Sats>().expect("round trip"), sats);
}

#[test]
fn sats_rejects_anything_but_its_display_form() {
    for rejected in [
        "25000",
        "25000 msat",
        "25000sat",
        "0.5 sat",
        "sat",
        "",
        "+5 sat",
        "-5 sat",
        "18446744073709551616 sat",
    ] {
        let error = rejected
            .parse::<Sats>()
            .expect_err("only the display form parses");
        assert_eq!(error.code, crate::ErrorCode::InvalidInput);
    }
}
