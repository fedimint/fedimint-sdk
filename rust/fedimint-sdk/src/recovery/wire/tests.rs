use super::*;

#[test]
fn every_state_round_trips() {
    for state in [
        RecoveryState::Running { progress: None },
        RecoveryState::Done,
        RecoveryState::Failed {
            reason: "gone".to_owned(),
        },
    ] {
        let encoded = encode_state(&state).expect("encode");
        assert_eq!(decode_state(&encoded).expect("decode"), state);
    }
}

/// Progress is not on the wire: encoding it and decoding the result loses it, rather than
/// round-tripping it the way the rest of `Running`'s (empty) shape does.
#[test]
fn progress_does_not_survive_a_round_trip() {
    let running = RecoveryState::Running {
        progress: Some(crate::RecoveryProgress {
            complete: 3,
            total: 10,
        }),
    };
    let encoded = encode_state(&running).expect("encode");
    assert_eq!(encoded, "\"Running\"");
    assert_eq!(
        decode_state(&encoded).expect("decode"),
        RecoveryState::Running { progress: None }
    );
}

#[test]
fn a_state_this_build_does_not_know_is_refused() {
    assert_eq!(
        decode_state(r#"{"Paused":{}}"#).expect_err("refused").code,
        ErrorCode::Internal
    );
}

#[test]
fn the_wire_is_the_documented_shape() {
    assert_eq!(
        encode_state(&RecoveryState::Running { progress: None }).expect("encode"),
        "\"Running\""
    );
    assert_eq!(
        encode_state(&RecoveryState::Failed {
            reason: "x".to_owned(),
        })
        .expect("encode"),
        r#"{"Failed":{"reason":"x"}}"#
    );
}
