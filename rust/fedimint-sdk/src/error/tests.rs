use super::*;

/// One sample of every case this build knows, for the checks that must
/// hold across all of them.
fn every_known_detail() -> Vec<ErrorDetails> {
    vec![
        ErrorDetails::InsufficientBalance {
            required: Amount::from_msats(1_500),
            available: Amount::from_msats(1_200),
        },
        ErrorDetails::NetworkMismatch {
            expected: Network::Bitcoin,
            compatible: vec![Network::Testnet, Network::Testnet4, Network::Signet],
            observed_prefix: "tb".to_owned(),
        },
        ErrorDetails::MixedModuleGenerations {
            modules: vec![
                ModuleGeneration::new("mint", 1),
                ModuleGeneration::new("ln", 2),
            ],
        },
        ErrorDetails::QuoteExpired {
            expires_at: Timestamp::from_epoch_millis(1_700_000_000_000),
            already_executed: false,
        },
        ErrorDetails::QuoteTermsChanged {
            quoted_total: Amount::from_msats(101_000),
            current_total: Amount::from_msats(103_500),
        },
        ErrorDetails::BalanceNotEmpty {
            remaining: Amount::from_msats(7_000),
        },
        ErrorDetails::StorageInUse {
            location: "/var/app/wallet".to_owned(),
        },
        ErrorDetails::SeedMismatch {
            location: "/var/app/wallet".to_owned(),
        },
        ErrorDetails::StorageOrphaned {
            location: "/var/app/wallet".to_owned(),
            seed_present: false,
        },
    ]
}

#[test]
fn error_display_formats_as_code_then_message() {
    let err = Error {
        code: ErrorCode::InsufficientBalance,
        message: "need 1000 msat, have 500 msat".to_string(),
        details: None,
    };
    assert_eq!(
        err.to_string(),
        "InsufficientBalance: need 1000 msat, have 500 msat"
    );
}

#[test]
fn error_debug_reads_as_code_then_message() {
    // `Debug` is `toDebugString()` in TypeScript, and ubrn's thrown wrapper builds its
    // `message` from it (the generated `toString()` is not an own property, so it is skipped).
    // An uncaught failure in a React Native app reads as this string, so it is the
    // `Display` text, not a struct dump with `details` and raw envelope bytes in it.
    let err = Error::with_details(
        ErrorCode::InsufficientBalance,
        "need 1000 msat, have 500 msat",
        ErrorDetails::InsufficientBalance {
            required: Amount::from_msats(1_000),
            available: Amount::from_msats(500),
        },
    );
    assert_eq!(
        format!("{err:?}"),
        "InsufficientBalance: need 1000 msat, have 500 msat"
    );
}

#[test]
fn new_builds_an_error_from_a_code_and_message() {
    // The constructor a binding layer uses; it must accept anything
    // string-shaped and preserve both fields verbatim.
    let from_str = Error::new(ErrorCode::QuoteExpired, "quote already executed");
    assert_eq!(from_str.code, ErrorCode::QuoteExpired);
    assert_eq!(from_str.message, "quote already executed");

    let from_string = Error::new(ErrorCode::Internal, String::from("worker died"));
    assert_eq!(from_string.code, ErrorCode::Internal);
    assert_eq!(from_string.message, "worker died");
    assert_eq!(from_string.to_string(), "Internal: worker died");
}

#[test]
fn new_attaches_no_details() {
    // `None` is the no-detail case, and it stays available: adding the
    // envelope did not make every error carry one.
    assert!(Error::new(ErrorCode::Timeout, "gave up").details.is_none());
}

#[test]
fn error_implements_std_error() {
    fn assert_std_error<E: core::error::Error>(_e: &E) {}
    let err = Error {
        code: ErrorCode::Internal,
        message: "boom".to_string(),
        details: None,
    };
    assert_std_error(&err);
}

#[test]
fn with_details_carries_insufficient_balance_amounts() {
    let err = Error::with_details(
        ErrorCode::InsufficientBalance,
        "balance is short",
        ErrorDetails::InsufficientBalance {
            required: Amount::from_msats(1_500),
            available: Amount::from_msats(1_200),
        },
    );
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    match err.detail() {
        Some(ErrorDetails::InsufficientBalance {
            required,
            available,
        }) => {
            assert_eq!(*required, Amount::from_msats(1_500));
            assert_eq!(*available, Amount::from_msats(1_200));
            // The shortfall a UI wants is the caller's subtraction, and
            // it is exact rather than a third field that could drift.
            assert_eq!(
                required.checked_sub(*available),
                Some(Amount::from_msats(300))
            );
        }
        other => panic!("expected an InsufficientBalance detail, got {other:?}"),
    }
}

#[test]
fn network_mismatch_carries_what_was_observed_not_an_invented_network() {
    // A `tb1…` address, rejected by a mainnet federation. Its encoding
    // proves "some test network" and no more, so that is what is carried.
    let err = Error::with_details(
        ErrorCode::NetworkMismatch,
        "wrong network",
        ErrorDetails::NetworkMismatch {
            expected: Network::Bitcoin,
            compatible: vec![Network::Testnet, Network::Testnet4, Network::Signet],
            observed_prefix: "tb".to_owned(),
        },
    );
    match err.detail() {
        Some(ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        }) => {
            assert_eq!(*expected, Network::Bitcoin);
            assert_eq!(
                compatible,
                &vec![Network::Testnet, Network::Testnet4, Network::Signet]
            );
            assert_eq!(observed_prefix, "tb");
            // The mismatch is exactly this, and it needs no exact
            // `actual` to be decidable.
            assert!(!compatible.contains(expected));
        }
        other => panic!("expected a NetworkMismatch detail, got {other:?}"),
    }
}

#[test]
fn network_mismatch_expresses_a_network_this_crate_cannot_name() {
    // A BOLT11 `sb` (simnet) invoice. `Network` has no variant for it, so
    // the compatible set is empty and the prefix is the only ground
    // truth, which is a real answer, not a missing one.
    let err = Error::with_details(
        ErrorCode::NetworkMismatch,
        "wrong network",
        ErrorDetails::NetworkMismatch {
            expected: Network::Bitcoin,
            compatible: Vec::new(),
            observed_prefix: "sb".to_owned(),
        },
    );
    match err.detail() {
        Some(ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        }) => {
            assert!(compatible.is_empty());
            assert_eq!(observed_prefix, "sb");
            // An empty set still proves the mismatch.
            assert!(!compatible.contains(expected));
        }
        other => panic!("expected a NetworkMismatch detail, got {other:?}"),
    }
}

#[test]
fn network_mismatch_narrows_to_one_network_where_the_encoding_pins_it() {
    // A BOLT11 `tbs` invoice does pin signet, and a single-entry set says
    // so, the shape carries precision where precision exists.
    let detail = ErrorDetails::NetworkMismatch {
        expected: Network::Bitcoin,
        compatible: vec![Network::Signet],
        observed_prefix: "tbs".to_owned(),
    };
    match &detail {
        ErrorDetails::NetworkMismatch { compatible, .. } => {
            assert_eq!(compatible, &vec![Network::Signet]);
        }
        other => panic!("expected a NetworkMismatch detail, got {other:?}"),
    }
}

#[test]
fn with_details_names_the_conflicting_modules_and_generations() {
    let err = Error::with_details(
        ErrorCode::UnsupportedFederation,
        "mixed module generations",
        ErrorDetails::MixedModuleGenerations {
            modules: vec![
                ModuleGeneration::new("mint", 1),
                ModuleGeneration::new("ln", 2),
                ModuleGeneration::new(String::from("wallet"), 2),
            ],
        },
    );
    assert_eq!(err.code, ErrorCode::UnsupportedFederation);
    match err.detail() {
        Some(ErrorDetails::MixedModuleGenerations { modules }) => {
            // The whole point of the case: the modules are readable
            // without touching `message`.
            let named: Vec<(&str, u32)> = modules
                .iter()
                .map(|m| (m.kind.as_str(), m.generation))
                .collect();
            assert_eq!(named, vec![("mint", 1), ("ln", 2), ("wallet", 2)]);
            // A conflict needs at least two participants.
            assert!(modules.len() >= 2);
        }
        other => panic!("expected a MixedModuleGenerations detail, got {other:?}"),
    }
}

#[test]
fn module_generation_new_records_kind_and_generation() {
    let module = ModuleGeneration::new("mint", 1);
    assert_eq!(module.kind, "mint");
    assert_eq!(module.generation, 1);
    // A generation this SDK has never heard of is reported faithfully
    // rather than flattened away.
    assert_eq!(ModuleGeneration::new("ln", 7).generation, 7);
}

#[test]
fn quote_expired_detail_separates_a_lapsed_window_from_a_reused_quote() {
    let lapsed = Error::with_details(
        ErrorCode::QuoteExpired,
        "quote expired",
        ErrorDetails::QuoteExpired {
            expires_at: Timestamp::from_epoch_millis(1_700_000_000_000),
            already_executed: false,
        },
    );
    match lapsed.detail() {
        Some(ErrorDetails::QuoteExpired {
            expires_at,
            already_executed,
        }) => {
            assert_eq!(*expires_at, Timestamp::from_epoch_millis(1_700_000_000_000));
            assert!(!already_executed);
        }
        other => panic!("expected a QuoteExpired detail, got {other:?}"),
    }

    // What a binding layer reports for a quote object used twice.
    let reused = Error::with_details(
        ErrorCode::QuoteExpired,
        "quote already executed",
        ErrorDetails::QuoteExpired {
            expires_at: Timestamp::from_epoch_millis(1_700_000_000_000),
            already_executed: true,
        },
    );
    match reused.detail() {
        Some(ErrorDetails::QuoteExpired {
            already_executed, ..
        }) => assert!(already_executed),
        other => panic!("expected a QuoteExpired detail, got {other:?}"),
    }
}

#[test]
fn quote_terms_changed_detail_carries_the_old_and_new_total() {
    let err = Error::with_details(
        ErrorCode::QuoteChanged,
        "the fee moved",
        ErrorDetails::QuoteTermsChanged {
            quoted_total: Amount::from_msats(101_000),
            current_total: Amount::from_msats(103_500),
        },
    );
    assert_eq!(err.code, ErrorCode::QuoteChanged);
    match err.detail() {
        Some(ErrorDetails::QuoteTermsChanged {
            quoted_total,
            current_total,
        }) => {
            assert_eq!(*quoted_total, Amount::from_msats(101_000));
            assert_eq!(*current_total, Amount::from_msats(103_500));
        }
        other => panic!("expected a QuoteTermsChanged detail, got {other:?}"),
    }
}

#[test]
fn balance_not_empty_detail_carries_what_is_left() {
    let err = Error::with_details(
        ErrorCode::BalanceNotEmpty,
        "still holding funds",
        ErrorDetails::BalanceNotEmpty {
            remaining: Amount::from_msats(7_000),
        },
    );
    match err.detail() {
        Some(ErrorDetails::BalanceNotEmpty { remaining }) => {
            assert_eq!(*remaining, Amount::from_msats(7_000));
        }
        other => panic!("expected a BalanceNotEmpty detail, got {other:?}"),
    }
}

#[test]
fn storage_details_carry_the_location() {
    let in_use = Error::with_details(
        ErrorCode::StorageInUse,
        "already open",
        ErrorDetails::StorageInUse {
            location: "/var/app/wallet".to_owned(),
        },
    );
    match in_use.detail() {
        Some(ErrorDetails::StorageInUse { location }) => {
            assert_eq!(location, "/var/app/wallet");
        }
        other => panic!("expected a StorageInUse detail, got {other:?}"),
    }

    let mismatch = Error::with_details(
        ErrorCode::SeedMismatch,
        "different seed",
        ErrorDetails::SeedMismatch {
            location: "/var/app/wallet".to_owned(),
        },
    );
    match mismatch.detail() {
        Some(ErrorDetails::SeedMismatch { location }) => {
            assert_eq!(location, "/var/app/wallet");
        }
        other => panic!("expected a SeedMismatch detail, got {other:?}"),
    }
}

#[test]
fn orphaned_storage_has_its_own_code_distinct_from_a_backend_fault() {
    // The point of the code: "state with no usable seed" is permanent and
    // needs a human; a failed read or write is transient and worth
    // retrying. A caller separates them on `code` alone, never by
    // reading `message`.
    fn worth_retrying(err: &Error) -> bool {
        // A backend fault may be gone next time; nothing else here is.
        matches!(err.code, ErrorCode::Storage)
    }

    let orphaned = Error::with_details(
        ErrorCode::StorageOrphaned,
        "storage holds federation state but no usable seed",
        ErrorDetails::StorageOrphaned {
            location: "/var/app/wallet".to_owned(),
            seed_present: false,
        },
    );
    let backend_fault = Error::new(ErrorCode::Storage, "write failed: device is full");

    assert_ne!(orphaned.code, backend_fault.code);
    assert!(!worth_retrying(&orphaned));
    assert!(worth_retrying(&backend_fault));
}

#[test]
fn storage_orphaned_detail_names_the_location_and_which_condition() {
    // No seed entry at all: the state came from a seed that is not here.
    let absent = Error::with_details(
        ErrorCode::StorageOrphaned,
        "no seed beside the state",
        ErrorDetails::StorageOrphaned {
            location: "/var/app/wallet".to_owned(),
            seed_present: false,
        },
    );
    match absent.detail() {
        Some(ErrorDetails::StorageOrphaned {
            location,
            seed_present,
        }) => {
            assert_eq!(location, "/var/app/wallet");
            assert!(!seed_present);
        }
        other => panic!("expected a StorageOrphaned detail, got {other:?}"),
    }

    // An entry that exists and this build cannot use: possibly a newer
    // on-disk format, which is why the two conditions are told apart: the
    // first thing to try here is a newer build, not a fresh seed.
    let unreadable = Error::with_details(
        ErrorCode::StorageOrphaned,
        "the seed entry did not decode",
        ErrorDetails::StorageOrphaned {
            location: "/var/app/wallet".to_owned(),
            seed_present: true,
        },
    );
    match unreadable.detail() {
        Some(ErrorDetails::StorageOrphaned {
            location,
            seed_present,
        }) => {
            assert_eq!(location, "/var/app/wallet");
            assert!(seed_present);
        }
        other => panic!("expected a StorageOrphaned detail, got {other:?}"),
    }
}

#[test]
fn a_diagnostic_carries_the_same_structured_detail_an_error_would() {
    // What a quarantined federation records: the code an equivalent
    // `Error` would carry, and the very same details envelope. The
    // modules that disagree are readable without parsing `message`, which
    // is the requirement the free-form-text version could not meet.
    let why = Diagnostic::with_details(
        ErrorCode::UnsupportedFederation,
        "mixed module generations",
        ErrorDetails::MixedModuleGenerations {
            modules: vec![
                ModuleGeneration::new("mint", 1),
                ModuleGeneration::new("ln", 2),
            ],
        },
    );
    assert_eq!(why.code, ErrorCode::UnsupportedFederation);
    assert_eq!(
        why.to_string(),
        "UnsupportedFederation: mixed module generations"
    );
    match why.detail() {
        Some(ErrorDetails::MixedModuleGenerations { modules }) => {
            let named: Vec<(&str, u32)> = modules
                .iter()
                .map(|m| (m.kind.as_str(), m.generation))
                .collect();
            assert_eq!(named, vec![("mint", 1), ("ln", 2)]);
        }
        other => panic!("expected a MixedModuleGenerations detail, got {other:?}"),
    }

    // The envelope's own accessors read the same on a diagnostic as on an
    // error, which is what lets one boundary projection serve both.
    let envelope = why.details.as_ref().expect("a detail");
    assert_eq!(envelope.kind(), "MixedModuleGenerations");
    assert_eq!(envelope.version(), 1);
    assert!(envelope.is_interpreted());

    // And a diagnosis with nothing structured to add is still a complete
    // one: `code` is authoritative on its own.
    let bare = Diagnostic::new(ErrorCode::FederationUnreachable, "no guardian answered");
    assert!(bare.details.is_none());
    assert!(bare.detail().is_none());
}

#[test]
fn a_diagnostic_and_an_error_convert_both_ways_unchanged() {
    let err = Error::with_details(
        ErrorCode::UnsupportedFederation,
        "mixed module generations",
        ErrorDetails::MixedModuleGenerations {
            modules: vec![
                ModuleGeneration::new("mint", 1),
                ModuleGeneration::new("ln", 2),
            ],
        },
    );
    let details = err.details.clone();

    // How the SDK records the failure that stopped a federation opening.
    let recorded = Diagnostic::from(err);
    assert_eq!(recorded.code, ErrorCode::UnsupportedFederation);
    assert_eq!(recorded.message, "mixed module generations");
    assert_eq!(recorded.details, details);

    // And how a caller raises a recorded diagnosis back as an error.
    let raised: Error = recorded.clone().into();
    assert_eq!(raised.code, recorded.code);
    assert_eq!(raised.message, recorded.message);
    assert_eq!(raised.details, recorded.details);
    assert_eq!(raised.to_string(), recorded.to_string());

    // A round trip is lossless in the public surface, which is what makes
    // the two types one mechanism rather than two taxonomies.
    assert_eq!(Diagnostic::from(raised), recorded);
}

#[test]
fn diagnostics_compare_by_their_public_fields() {
    // A status holding one of these is diffed to decide whether anything
    // changed, so equality has to mean what a reader expects: the reason
    // the shared piece is this type and not `Error`, which carries an
    // internal source chain and is deliberately not comparable.
    let one = Diagnostic::with_details(
        ErrorCode::StorageOrphaned,
        "storage holds state but no usable seed",
        ErrorDetails::StorageOrphaned {
            location: "/var/app/wallet".to_owned(),
            seed_present: false,
        },
    );
    assert_eq!(one, one.clone());
    assert_ne!(
        one,
        Diagnostic::new(
            ErrorCode::StorageOrphaned,
            "storage holds state but no usable seed"
        )
    );
    assert_ne!(
        one,
        Diagnostic::with_details(
            ErrorCode::StorageOrphaned,
            "storage holds state but no usable seed",
            ErrorDetails::StorageOrphaned {
                location: "/var/app/wallet".to_owned(),
                seed_present: true,
            },
        )
    );
}

#[test]
fn a_diagnostic_keeps_an_uninterpretable_detail_as_a_value() {
    // The skippable-payload property has to hold here too: a quarantine
    // written by a newer SDK degrades to "there is a detail I cannot
    // interpret", stated with a kind and a version, and the code and
    // message still describe the situation completely.
    let why = Diagnostic::with_raw_details(
        ErrorCode::UnsupportedFederation,
        "this federation's configuration is refused",
        RawErrorDetails::new(9, "SomethingNewerThanThisBuild", vec![0x01, 0x02]),
    );
    assert_eq!(why.code, ErrorCode::UnsupportedFederation);
    assert!(why.detail().is_none());

    let envelope = why.details.expect("the detail is preserved, not dropped");
    assert!(!envelope.is_interpreted());
    assert_eq!(envelope.kind(), "SomethingNewerThanThisBuild");
    assert_eq!(envelope.version(), 9);
    assert!(envelope.version() > RawErrorDetails::CURRENT_VERSION);
    assert_eq!(
        envelope
            .raw()
            .expect("an opaque envelope keeps its bytes")
            .payload,
        vec![0x01, 0x02]
    );
}

#[test]
fn every_known_detail_belongs_to_a_shipped_envelope_version() {
    for detail in every_known_detail() {
        let version = detail.version();
        assert!(
            version >= 1 && version <= RawErrorDetails::CURRENT_VERSION,
            "{detail:?} reports version {version}, outside 1..={}",
            RawErrorDetails::CURRENT_VERSION
        );
    }
}

#[test]
fn every_known_detail_has_a_distinct_stable_kind() {
    // The kind string is the wire discriminator, so two cases sharing one
    // would make the projection ambiguous.
    let details = every_known_detail();
    let mut kinds: Vec<&str> = details.iter().map(|detail| detail.kind()).collect();
    kinds.sort_unstable();
    let count = kinds.len();
    kinds.dedup();
    assert_eq!(kinds.len(), count, "two cases share a kind string");
    for detail in &details {
        assert!(!detail.kind().is_empty());
        assert!(detail.kind().is_ascii());
    }
}

#[test]
fn an_interpreted_envelope_keeps_the_producer_version_through_projection() {
    // A version-7 producer emitting a version-1 kind: the case's own
    // introduction version must not overwrite how far ahead the producer
    // declared itself to be.
    let envelope = DetailEnvelope::Interpreted {
        detail: ErrorDetails::BalanceNotEmpty {
            remaining: Amount::from_msats(7_000),
        },
        producer_version: 7,
    };
    assert_eq!(envelope.kind(), "BalanceNotEmpty");
    assert_eq!(envelope.version(), 7);
    // The introduction version is a different question, still answerable
    // from the typed case.
    assert_eq!(envelope.typed().expect("interpreted").version(), 1);
    assert!(envelope.is_interpreted());
    // The bytes were spent decoding it; the boundary encoder re-derives
    // them from the typed case if it ever crosses again.
    assert!(envelope.raw().is_none());
}

#[test]
fn an_uninterpretable_envelope_leaves_code_and_message_intact() {
    // A binding built against an older SDK meeting a kind it has no
    // projection for. It read the whole record (version, kind, and the
    // payload by its length) and simply has no typed case to build, so
    // the failure is still fully described and the detail is observable
    // rather than dropped or fatal.
    let err = Error::with_raw_details(
        ErrorCode::InsufficientBalance,
        "balance is short",
        RawErrorDetails::new(9, "SomethingNewerThanThisBuild", vec![0x01, 0x02, 0x03]),
    );

    // The code still branches, and the message still reads.
    assert_eq!(err.code, ErrorCode::InsufficientBalance);
    assert_eq!(err.message, "balance is short");
    assert_eq!(
        err.to_string(),
        "InsufficientBalance: balance is short",
        "an uninterpretable detail must not change how an error renders"
    );

    // No typed case, and that is not an error.
    assert!(err.detail().is_none());

    let envelope = err.details.expect("the detail is preserved, not dropped");
    assert!(!envelope.is_interpreted());
    // The producer's declared version is readable, so "this came from
    // something newer than me" is a statement rather than a guess, and it
    // reads off the envelope without caring which state it is in.
    assert_eq!(envelope.version(), 9);
    assert!(envelope.version() > RawErrorDetails::CURRENT_VERSION);
    assert_eq!(envelope.kind(), "SomethingNewerThanThisBuild");

    let raw = envelope.raw().expect("an opaque envelope keeps its bytes");
    // The opaque payload survived intact, skipped rather than parsed:
    // which is the whole reason an unknown kind is decodable at all.
    assert_eq!(raw.payload, vec![0x01, 0x02, 0x03]);
}

#[test]
fn an_envelope_accepts_an_undeclared_version_and_no_kind() {
    // A decoder that cannot tell what the producer was speaking, and got
    // no kind either, still has something honest to record: `0` is
    // reserved for "unstated" and is never a real envelope version.
    let envelope = DetailEnvelope::Opaque {
        raw: RawErrorDetails::new(0, "", Vec::new()),
    };
    assert!(!envelope.is_interpreted());
    assert_eq!(envelope.version(), 0);
    assert!(envelope.kind().is_empty());
    assert_ne!(0, RawErrorDetails::CURRENT_VERSION);
}

/// The canonical hand-written projection the docs describe: dispatch on
/// the kind, then perform **exact, checked consumption** of the frozen
/// layout. A payload that is short, or that has bytes left over, does
/// not match the kind's frozen layout and is not projected: the caller
/// keeps the raw envelope as `Opaque` instead. Nothing here can panic
/// on boundary input, per the crate's no-panic rule.
fn project(raw: &RawErrorDetails) -> Option<ErrorDetails> {
    raw.decode()
}

/// Builds the error a boundary would hand on: the typed case when the
/// projection succeeded (with the producer's declared version carried
/// through, never this build's), and the raw envelope kept opaque when
/// it did not.
fn project_or_keep_raw(raw: RawErrorDetails) -> Error {
    let envelope = raw.to_envelope();
    Error {
        code: ErrorCode::InsufficientBalance,
        message: "balance is short".into(),
        details: Some(envelope),
    }
}

#[test]
fn projection_preserves_the_producer_version_through_the_decoder_path() {
    // A version-7 producer emitting the version-1 kind, decoded through
    // the canonical path: what the envelope reports afterwards is the
    // producer's declared version, not this build's and not the case's
    // introduction version.
    let payload = [0u8, 0, 0, 0, 0, 0, 0x05, 0xDC, 0, 0, 0, 0, 0, 0, 0x04, 0xB0];
    let raw = RawErrorDetails::new(7, "InsufficientBalance", payload);

    let err = project_or_keep_raw(raw);
    let envelope = err.details.expect("projected");
    assert!(envelope.is_interpreted());
    assert_eq!(envelope.version(), 7);
    assert_eq!(envelope.typed().expect("interpreted").version(), 1);
}

#[test]
fn a_payload_that_a_reader_understood_projects_to_the_typed_case() {
    let payload = [0u8, 0, 0, 0, 0, 0, 0x05, 0xDC, 0, 0, 0, 0, 0, 0, 0x04, 0xB0];
    let raw = RawErrorDetails::new(
        RawErrorDetails::CURRENT_VERSION,
        "InsufficientBalance",
        payload,
    );
    assert_eq!(raw.payload.len(), 16);
    let kind = raw.kind.clone();

    let err = project_or_keep_raw(raw);
    match err.detail() {
        Some(ErrorDetails::InsufficientBalance {
            required,
            available,
        }) => {
            assert_eq!(*required, Amount::from_msats(1_500));
            assert_eq!(*available, Amount::from_msats(1_200));
        }
        other => panic!("expected an InsufficientBalance detail, got {other:?}"),
    }
    // The kind the projection dispatched on is the kind the case reports.
    assert_eq!(err.details.expect("a detail").kind(), kind);
}

#[test]
fn a_short_payload_for_a_known_kind_stays_opaque_without_panicking() {
    // Half a field short: uninterpretable. The decoder must neither
    // guess at the missing value nor panic: it keeps the envelope raw.
    let raw = RawErrorDetails::new(
        RawErrorDetails::CURRENT_VERSION,
        "InsufficientBalance",
        vec![0u8; 12],
    );
    let err = project_or_keep_raw(raw);
    assert_eq!(err.detail(), None);
    let envelope = err.details.expect("the raw envelope is kept");
    assert!(!envelope.is_interpreted());
    assert_eq!(
        envelope
            .raw()
            .expect("opaque keeps its bytes")
            .payload
            .len(),
        12
    );
}

#[test]
fn a_trailing_payload_for_a_known_kind_stays_opaque() {
    // One byte too many: the layout is frozen, so this payload is not a
    // valid instance of the kind. Projecting it anyway would silently
    // discard the surplus; the reader rules require it to stay opaque,
    // with every byte intact.
    let mut payload = vec![0u8; 16];
    payload.push(0xFF);
    let raw = RawErrorDetails::new(
        RawErrorDetails::CURRENT_VERSION,
        "InsufficientBalance",
        payload,
    );
    let err = project_or_keep_raw(raw);
    assert_eq!(err.detail(), None);
    let envelope = err.details.expect("the raw envelope is kept");
    assert!(!envelope.is_interpreted());
    assert_eq!(
        envelope
            .raw()
            .expect("opaque keeps its bytes")
            .payload
            .len(),
        17
    );
}

#[test]
fn an_error_stays_small_enough_to_return_by_value() {
    // `Result<T, Error>` is the return type of every fallible call in this
    // crate, so the details envelope must not bloat it. This is why
    // `DetailEnvelope` is a dichotomy and not a raw half beside a typed
    // half: holding both at once pushed `Error` past 128 bytes, which is
    // `clippy::result_large_err`'s threshold and a hard error here, at
    // every synchronous `Result`-returning call site in the crate.
    //
    // The bound is that threshold rather than today's size, so this fails
    // for the reason a reader would expect: a field added to `Error` or to
    // the envelope has made every fallible call more expensive to return.
    const CLIPPY_LARGE_ERR_THRESHOLD: usize = 128;
    assert!(
        core::mem::size_of::<Error>() <= CLIPPY_LARGE_ERR_THRESHOLD,
        "Error grew to {} bytes, over clippy::result_large_err's {CLIPPY_LARGE_ERR_THRESHOLD}",
        core::mem::size_of::<Error>()
    );

    // `Diagnostic` is those same three fields as a value, so it is the same
    // size, and a status that holds one costs no more than an error does.
    // Keeping them two types is what lets a status carry the envelope
    // without `Error` nesting a record inside itself to provide it.
    assert_eq!(
        core::mem::size_of::<Diagnostic>(),
        core::mem::size_of::<Error>(),
        "Diagnostic is meant to be Error's three fields and nothing more"
    );
}

#[test]
fn details_are_matchable_with_a_wildcard_arm() {
    // How a forward-compatible caller reads the envelope: branch on
    // `code`, enrich from `detail()`, and fall through for anything else.
    fn shortfall(err: &Error) -> Option<Amount> {
        match err.detail() {
            Some(ErrorDetails::InsufficientBalance {
                required,
                available,
            }) => required.checked_sub(*available),
            _ => None,
        }
    }

    let detailed = Error::with_details(
        ErrorCode::InsufficientBalance,
        "balance is short",
        ErrorDetails::InsufficientBalance {
            required: Amount::from_msats(1_500),
            available: Amount::from_msats(1_200),
        },
    );
    assert_eq!(shortfall(&detailed), Some(Amount::from_msats(300)));

    // The same caller, unchanged, on an error whose detail it cannot
    // interpret and on one with no detail at all.
    let unknown = Error::with_raw_details(
        ErrorCode::InsufficientBalance,
        "balance is short",
        RawErrorDetails::new(9, "SomethingNewer", vec![0xFF]),
    );
    assert_eq!(shortfall(&unknown), None);
    assert_eq!(
        shortfall(&Error::new(ErrorCode::InsufficientBalance, "short")),
        None
    );
}

fn sample_cases() -> Vec<ErrorDetails> {
    vec![
        ErrorDetails::InsufficientBalance {
            required: Amount::from_msats(1_500),
            available: Amount::from_msats(1_200),
        },
        ErrorDetails::NetworkMismatch {
            expected: Network::Bitcoin,
            compatible: vec![Network::Testnet4, Network::Signet],
            observed_prefix: "tb".into(),
        },
        ErrorDetails::MixedModuleGenerations {
            modules: vec![
                ModuleGeneration::new("mint", 1),
                ModuleGeneration::new("lnv2", 2),
            ],
        },
        ErrorDetails::QuoteExpired {
            expires_at: Timestamp::from_epoch_millis(1_700_000_000_000),
            already_executed: true,
        },
        ErrorDetails::QuoteExpired {
            expires_at: Timestamp::from_epoch_millis(1_700_000_000_123),
            already_executed: false,
        },
        ErrorDetails::QuoteTermsChanged {
            quoted_total: Amount::from_msats(5_000),
            current_total: Amount::from_msats(5_500),
        },
        ErrorDetails::BalanceNotEmpty {
            remaining: Amount::from_msats(42_000),
        },
        ErrorDetails::StorageInUse {
            location: "/var/data/fedimint-db".into(),
        },
        ErrorDetails::SeedMismatch {
            location: "/var/data/fedimint-db".into(),
        },
        ErrorDetails::StorageOrphaned {
            location: "browser-origin-namespace".into(),
            seed_present: true,
        },
        ErrorDetails::StorageOrphaned {
            location: "browser-origin-namespace".into(),
            seed_present: false,
        },
    ]
}

#[test]
fn all_nine_error_details_variants_round_trip_cleanly() {
    for original in sample_cases() {
        let raw = original.to_raw(5);
        assert_eq!(raw.version, 5);
        assert_eq!(raw.kind, original.kind());

        let decoded = raw.decode().expect("decodes cleanly");
        assert_eq!(decoded, original);

        let envelope = DetailEnvelope::from_raw(raw.clone());
        assert!(envelope.is_interpreted());
        assert_eq!(envelope.version(), 5);
        assert_eq!(envelope.typed(), Some(&original));

        let back_to_raw = envelope.to_raw();
        assert_eq!(back_to_raw, raw);
    }
}

#[test]
fn every_variant_rejects_truncated_payload_and_stays_opaque() {
    for original in sample_cases() {
        let payload = original.encode_payload();
        // Truncate by 1 byte
        if !payload.is_empty() {
            let truncated = &payload[..payload.len() - 1];
            assert_eq!(
                ErrorDetails::decode_payload(original.kind(), truncated),
                None,
                "truncated payload for {} must not decode",
                original.kind()
            );

            let raw = RawErrorDetails::new(1, original.kind(), truncated);
            let env = raw.to_envelope();
            assert!(!env.is_interpreted());
            assert!(matches!(env, DetailEnvelope::Opaque { .. }));
        }
    }
}

#[test]
fn every_variant_rejects_trailing_bytes_and_stays_opaque() {
    for original in sample_cases() {
        let mut payload = original.encode_payload();
        payload.push(0xFF); // append trailing byte
        assert_eq!(
            ErrorDetails::decode_payload(original.kind(), &payload),
            None,
            "trailing bytes for {} must not decode",
            original.kind()
        );

        let raw = RawErrorDetails::new(1, original.kind(), payload);
        let env = raw.to_envelope();
        assert!(!env.is_interpreted());
        assert!(matches!(env, DetailEnvelope::Opaque { .. }));
    }
}

#[test]
fn invalid_boolean_values_are_uninterpretable() {
    // QuoteExpired with already_executed = 2 or 255
    let mut w = PayloadWriter::new();
    w.write_u64(1_700_000_000_000);
    let mut payload = w.finish();
    payload.push(2);
    assert_eq!(ErrorDetails::decode_payload("QuoteExpired", &payload), None);

    // StorageOrphaned with seed_present = 255
    let mut w = PayloadWriter::new();
    w.write_str("test-loc");
    let mut payload = w.finish();
    payload.push(255);
    assert_eq!(
        ErrorDetails::decode_payload("StorageOrphaned", &payload),
        None
    );
}

#[test]
fn invalid_utf8_strings_are_uninterpretable() {
    // StorageInUse with invalid UTF-8
    let mut w = PayloadWriter::new();
    w.write_u32(2); // length 2
    let mut payload = w.finish();
    payload.extend_from_slice(&[0xFF, 0xFE]); // invalid UTF-8
    assert_eq!(ErrorDetails::decode_payload("StorageInUse", &payload), None);
}

#[test]
fn network_mismatch_filters_unknown_compatible_networks_and_rejects_unknown_expected() {
    // Unknown expected network -> uninterpretable
    let mut w = PayloadWriter::new();
    w.write_str("Dogecoin"); // unknown expected
    w.write_u32(0);
    w.write_str("bc");
    assert_eq!(
        ErrorDetails::decode_payload("NetworkMismatch", &w.finish()),
        None
    );

    // Known expected, but compatible list contains an unnameable network ("Simnet")
    let mut w = PayloadWriter::new();
    w.write_str("Bitcoin");
    w.write_u32(2);
    w.write_str("Testnet4");
    w.write_str("Simnet"); // unrepresentable in this SDK's enum
    w.write_str("bc");
    let decoded = ErrorDetails::decode_payload("NetworkMismatch", &w.finish())
        .expect("decodes while safely omitting unnameable compatible network");

    match decoded {
        ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        } => {
            assert_eq!(expected, Network::Bitcoin);
            assert_eq!(compatible, vec![Network::Testnet4]);
            assert_eq!(observed_prefix, "bc");
        }
        other => panic!("expected NetworkMismatch, got {other:?}"),
    }
}

#[test]
fn network_mismatch_deduplicates_compatible_networks() {
    // The field is documented as free of duplicates; the decoder must
    // enforce that against untrusted input rather than trust the
    // producer to have upheld it.
    let mut w = PayloadWriter::new();
    w.write_str("Bitcoin");
    w.write_u32(3);
    w.write_str("Testnet4");
    w.write_str("Testnet4"); // repeated
    w.write_str("Signet");
    w.write_str("bc");
    let decoded = ErrorDetails::decode_payload("NetworkMismatch", &w.finish())
        .expect("decodes while deduplicating compatible networks");

    match decoded {
        ErrorDetails::NetworkMismatch { compatible, .. } => {
            assert_eq!(compatible, vec![Network::Testnet4, Network::Signet]);
        }
        other => panic!("expected NetworkMismatch, got {other:?}"),
    }
}

#[test]
fn mixed_module_generations_rejects_fewer_than_two_modules() {
    // Documented as always having at least two entries: a conflict needs
    // at least two participants, so a payload claiming zero or one is not
    // a valid instance of this kind, however cleanly it decodes.
    let mut w = PayloadWriter::new();
    w.write_u32(0);
    assert_eq!(
        ErrorDetails::decode_payload("MixedModuleGenerations", &w.finish()),
        None
    );

    let mut w = PayloadWriter::new();
    w.write_u32(1);
    w.write_str("mint");
    w.write_u32(1);
    assert_eq!(
        ErrorDetails::decode_payload("MixedModuleGenerations", &w.finish()),
        None
    );
}

#[test]
fn an_oversized_list_count_fails_fast_instead_of_over_allocating() {
    // A `count` field is untrusted wire input and must never size an
    // allocation before the elements it claims are validated to exist:
    // otherwise a few-byte payload could demand gigabytes of capacity
    // before a single element is read. With a count this large and no
    // element bytes behind it, decoding must return `None` immediately
    // rather than attempt to allocate or loop meaningfully.
    let mut w = PayloadWriter::new();
    w.write_str("Bitcoin");
    w.write_u32(u32::MAX);
    assert_eq!(
        ErrorDetails::decode_payload("NetworkMismatch", &w.finish()),
        None
    );

    let mut w = PayloadWriter::new();
    w.write_u32(u32::MAX);
    assert_eq!(
        ErrorDetails::decode_payload("MixedModuleGenerations", &w.finish()),
        None
    );
}

#[test]
fn fixed_byte_fixtures_match_frozen_wire_format() {
    // Golden vector fixtures for all 9 variants:
    // Round-trip tests verify that encoder and decoder agree with each other;
    // these fixed byte fixtures verify that neither has drifted from the
    // frozen wire format specification.

    // 1. InsufficientBalance:
    // required: u64 (be msats, 1000) + available: u64 (be msats, 500)
    let expected_insufficient = ErrorDetails::InsufficientBalance {
        required: Amount::from_msats(1000),
        available: Amount::from_msats(500),
    };
    let bytes_insufficient: &[u8] = &[
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xE8, // 1000 u64 be
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xF4, // 500 u64 be
    ];
    assert_eq!(expected_insufficient.encode_payload(), bytes_insufficient);
    assert_eq!(
        ErrorDetails::decode_payload("InsufficientBalance", bytes_insufficient),
        Some(expected_insufficient)
    );

    // 2. NetworkMismatch:
    // expected: str ("Bitcoin") + compatible: list<str> (["Testnet4"]) + observed_prefix: str ("tb1")
    let expected_network = ErrorDetails::NetworkMismatch {
        expected: Network::Bitcoin,
        compatible: vec![Network::Testnet4],
        observed_prefix: "tb1".to_string(),
    };
    let bytes_network: &[u8] = &[
        0x00, 0x00, 0x00, 0x07, b'B', b'i', b't', b'c', b'o', b'i',
        b'n', // expected: "Bitcoin"
        0x00, 0x00, 0x00, 0x01, // compatible count: 1
        0x00, 0x00, 0x00, 0x08, b'T', b'e', b's', b't', b'n', b'e', b't',
        b'4', // item: "Testnet4"
        0x00, 0x00, 0x00, 0x03, b't', b'b', b'1', // observed_prefix: "tb1"
    ];
    assert_eq!(expected_network.encode_payload(), bytes_network);
    assert_eq!(
        ErrorDetails::decode_payload("NetworkMismatch", bytes_network),
        Some(expected_network)
    );

    // 3. MixedModuleGenerations:
    // modules: list<record { kind: str, generation: u32 }>
    let expected_modules = ErrorDetails::MixedModuleGenerations {
        modules: vec![
            ModuleGeneration {
                kind: "mint".to_string(),
                generation: 1,
            },
            ModuleGeneration {
                kind: "ln".to_string(),
                generation: 2,
            },
        ],
    };
    let bytes_modules: &[u8] = &[
        0x00, 0x00, 0x00, 0x02, // list count: 2
        0x00, 0x00, 0x00, 0x04, b'm', b'i', b'n', b't', // kind: "mint"
        0x00, 0x00, 0x00, 0x01, // generation: 1
        0x00, 0x00, 0x00, 0x02, b'l', b'n', // kind: "ln"
        0x00, 0x00, 0x00, 0x02, // generation: 2
    ];
    assert_eq!(expected_modules.encode_payload(), bytes_modules);
    assert_eq!(
        ErrorDetails::decode_payload("MixedModuleGenerations", bytes_modules),
        Some(expected_modules)
    );

    // 4. QuoteExpired:
    // expires_at: u64 (be epoch ms, 1_700_000_000_000) + already_executed: bool (1 byte: 1)
    let expected_expired = ErrorDetails::QuoteExpired {
        expires_at: Timestamp::from_epoch_millis(1_700_000_000_000),
        already_executed: true,
    };
    let bytes_expired: &[u8] = &[
        0x00, 0x00, 0x01, 0x8B, 0xCF, 0xE5, 0x68, 0x00, // 1_700_000_000_000 u64 be
        0x01, // already_executed: true
    ];
    assert_eq!(expected_expired.encode_payload(), bytes_expired);
    assert_eq!(
        ErrorDetails::decode_payload("QuoteExpired", bytes_expired),
        Some(expected_expired)
    );

    // 5. QuoteTermsChanged:
    // quoted_total: u64 (be msats, 100_000) + current_total: u64 (be msats, 120_000)
    let expected_terms = ErrorDetails::QuoteTermsChanged {
        quoted_total: Amount::from_msats(100_000),
        current_total: Amount::from_msats(120_000),
    };
    let bytes_terms: &[u8] = &[
        0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x86, 0xA0, // 100_000 u64 be
        0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0xD4, 0xC0, // 120_000 u64 be
    ];
    assert_eq!(expected_terms.encode_payload(), bytes_terms);
    assert_eq!(
        ErrorDetails::decode_payload("QuoteTermsChanged", bytes_terms),
        Some(expected_terms)
    );

    // 6. BalanceNotEmpty:
    // remaining: u64 (be msats, 50_000)
    let expected_balance = ErrorDetails::BalanceNotEmpty {
        remaining: Amount::from_msats(50_000),
    };
    let bytes_balance: &[u8] = &[
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xC3, 0x50, // 50_000 u64 be
    ];
    assert_eq!(expected_balance.encode_payload(), bytes_balance);
    assert_eq!(
        ErrorDetails::decode_payload("BalanceNotEmpty", bytes_balance),
        Some(expected_balance)
    );

    // 7. StorageInUse:
    // location: str ("/tmp/db")
    let expected_in_use = ErrorDetails::StorageInUse {
        location: "/tmp/db".to_string(),
    };
    let bytes_in_use: &[u8] = &[
        0x00, 0x00, 0x00, 0x07, b'/', b't', b'm', b'p', b'/', b'd', b'b',
    ];
    assert_eq!(expected_in_use.encode_payload(), bytes_in_use);
    assert_eq!(
        ErrorDetails::decode_payload("StorageInUse", bytes_in_use),
        Some(expected_in_use)
    );

    // 8. SeedMismatch:
    // location: str ("memory")
    let expected_seed = ErrorDetails::SeedMismatch {
        location: "memory".to_string(),
    };
    let bytes_seed: &[u8] = &[0x00, 0x00, 0x00, 0x06, b'm', b'e', b'm', b'o', b'r', b'y'];
    assert_eq!(expected_seed.encode_payload(), bytes_seed);
    assert_eq!(
        ErrorDetails::decode_payload("SeedMismatch", bytes_seed),
        Some(expected_seed)
    );

    // 9. StorageOrphaned:
    // location: str ("/data") + seed_present: bool (1 byte: 0)
    let expected_orphaned = ErrorDetails::StorageOrphaned {
        location: "/data".to_string(),
        seed_present: false,
    };
    let bytes_orphaned: &[u8] = &[
        0x00, 0x00, 0x00, 0x05, b'/', b'd', b'a', b't', b'a', // location: "/data"
        0x00, // seed_present: false
    ];
    assert_eq!(expected_orphaned.encode_payload(), bytes_orphaned);
    assert_eq!(
        ErrorDetails::decode_payload("StorageOrphaned", bytes_orphaned),
        Some(expected_orphaned)
    );
}
