use super::*;

fn keys() -> [MemberKey; 3] {
    test_keys()
}

#[test]
fn a_member_key_round_trips_and_rejects_what_is_not_a_key() {
    let [key, ..] = keys();
    assert_eq!(key.to_string().parse::<MemberKey>().expect("parses"), key);

    let err = "02c6047f".parse::<MemberKey>().expect_err("too short");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn the_order_of_members_does_not_change_the_account() {
    let [a, b, c] = keys();
    let one = MultispendAccount::derive(&Policy::new(vec![c, a, b], 2)).expect("a valid policy");
    let other = MultispendAccount::derive(&Policy::new(vec![a, b, c], 2)).expect("a valid policy");
    assert_eq!(one.id(), other.id());
    assert_eq!(one.policy().members, vec![a, b, c]);
}

#[test]
fn the_threshold_is_part_of_the_account() {
    let [a, b, c] = keys();
    let id = |threshold| {
        MultispendAccount::derive(&Policy::new(vec![a, b, c], threshold))
            .expect("a valid policy")
            .id()
    };
    assert_ne!(id(2), id(3));
}

#[test]
fn a_policy_that_describes_no_account_is_refused() {
    let [a, b, _] = keys();
    for policy in [
        Policy::new(vec![], 1),
        Policy::new(vec![a, b], 0),
        Policy::new(vec![a, b], 3),
        Policy::new(vec![a, b, a], 2),
    ] {
        let err = MultispendAccount::derive(&policy).expect_err("refused");
        assert_eq!(err.code, ErrorCode::InvalidInput, "{policy:?}");
    }
}

#[test]
fn an_account_id_round_trips() {
    let [a, b, c] = keys();
    let account =
        MultispendAccount::derive(&Policy::new(vec![a, b, c], 2)).expect("a valid policy");
    let printed = account.id().to_string();
    assert_eq!(printed.len(), 64);
    assert_eq!(
        printed.parse::<MultispendAccountId>().expect("parses"),
        account.id()
    );
    assert!("not hex".parse::<MultispendAccountId>().is_err());
}
