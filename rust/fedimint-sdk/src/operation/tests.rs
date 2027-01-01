use super::*;
use crate::Timestamp;

/// A stand-in for one facade's state enum, and its details record, wired
/// up exactly the way a facade module wires up a real pair. Nothing here
/// is part of the public API; it exists so that the shape the facade
/// modules are asked to follow is compiled and checked in one place,
/// rather than being described in prose and discovered to be
/// unimplementable three times over.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProbeState {
    Running,
    Done,
}

/// The details record for [`ProbeState`]: a plain, concrete, non-generic
/// struct of owned fields, like every real one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProbeDetails {
    /// Stands in for a one-shot artifact fixed at creation.
    artifact: String,
    /// Stands in for a fact established at a transition that later
    /// states do not carry: absent until it is known, then set once.
    settled_at: Option<Timestamp>,
}

impl sealed::Sealed for ProbeState {}

impl OperationState for ProbeState {
    fn is_final(&self) -> bool {
        match self {
            ProbeState::Running => false,
            ProbeState::Done => true,
        }
    }
}

/// The inverse of every test driver's `encode_state` for [`ProbeState`]: a bare
/// `"Running"`/`"Done"` or a JSON-quoted `"\"Running\""`/`"\"Done\""`, matching whichever
/// form the calling driver wrote. Anything else is a state this fixture did not write.
fn decode_probe_state(encoded: &str) -> Result<ProbeState> {
    match encoded.trim_matches('"') {
        "Running" => Ok(ProbeState::Running),
        "Done" => Ok(ProbeState::Done),
        _ => Err(Error::new(
            ErrorCode::Internal,
            format!("unrecognised probe state: {encoded}"),
        )),
    }
}

impl sealed::Sealed for ProbeDetails {}

impl OperationDetails for ProbeDetails {}

impl DetailedOperationState for ProbeState {
    type Details = ProbeDetails;
}

/// The JSON shape [`ProbeDetails`] persists as.
///
/// Every real details record has one of these beside it, for the same reason this one does:
/// the record itself holds the crate's own value types (notes, an invoice, an address),
/// which are not serde types and should not become serde types just because one storage
/// format wants them to be. The wire record is where the JSON shape is pinned, and it is
/// what a facade hands to `create_operation`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ProbeDetailsWire {
    artifact: String,
    settled_at: Option<u64>,
}

impl From<&ProbeDetails> for ProbeDetailsWire {
    fn from(details: &ProbeDetails) -> ProbeDetailsWire {
        ProbeDetailsWire {
            artifact: details.artifact.clone(),
            settled_at: details.settled_at.map(Timestamp::epoch_millis),
        }
    }
}

impl From<ProbeDetailsWire> for ProbeDetails {
    fn from(wire: ProbeDetailsWire) -> ProbeDetails {
        ProbeDetails {
            artifact: wire.artifact,
            settled_at: wire.settled_at.map(Timestamp::from_epoch_millis),
        }
    }
}

/// The details record every probe operation is created with.
fn probe_details() -> ProbeDetails {
    ProbeDetails {
        artifact: "the notes, the invoice, the address".to_owned(),
        settled_at: None,
    }
}

/// A driver that replays scripted states instead of talking to a federation.
///
/// One script per `subscribe` call, taken in order, so a test can say what a second
/// subscription sees and what a re-subscription after a truncated stream sees. It exercises
/// the engine, which is the part of the observation contract that is written once; the six
/// real drivers are checked against the modules they map.
struct ScriptedDriver {
    /// One script per subscription, in order. An exhausted queue yields an empty stream.
    scripts: std::sync::Mutex<std::collections::VecDeque<Vec<Result<ProbeState>>>>,
    /// What `current` reports.
    current: std::sync::Mutex<ProbeState>,
    /// How many subscriptions were opened.
    subscriptions: std::sync::Mutex<usize>,
}

impl ScriptedDriver {
    /// A driver whose subscriptions replay `scripts` in order.
    fn new(scripts: Vec<Vec<Result<ProbeState>>>) -> Arc<ScriptedDriver> {
        Arc::new(ScriptedDriver {
            scripts: std::sync::Mutex::new(scripts.into()),
            current: std::sync::Mutex::new(ProbeState::Running),
            subscriptions: std::sync::Mutex::new(0),
        })
    }

    /// How many subscriptions have been opened so far.
    fn subscriptions(&self) -> usize {
        *self
            .subscriptions
            .lock()
            .expect("test mutex is never poisoned")
    }

    /// Changes what `current` will report from now on.
    fn set_current(&self, state: ProbeState) {
        *self.current.lock().expect("test mutex is never poisoned") = state;
    }
}

impl Driver<ProbeState> for ScriptedDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<ProbeState>> {
        Box::pin(async move {
            Ok(self
                .current
                .lock()
                .expect("test mutex is never poisoned")
                .clone())
        })
    }

    fn subscribe<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<ProbeState>>>> {
        Box::pin(async move {
            let script = {
                let mut scripts = self.scripts.lock().expect("test mutex is never poisoned");
                scripts.pop_front().unwrap_or_default()
            };
            *self
                .subscriptions
                .lock()
                .expect("test mutex is never poisoned") += 1;
            Ok(Box::pin(futures::stream::iter(script)) as BoxStream<'static, _>)
        })
    }

    fn same_state(&self, previous: &ProbeState, next: &ProbeState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &ProbeState) -> Result<String> {
        Ok(match state {
            ProbeState::Running => "\"Running\"".to_owned(),
            ProbeState::Done => "\"Done\"".to_owned(),
        })
    }

    fn decode_state(&self, encoded: &str) -> Result<ProbeState> {
        decode_probe_state(encoded)
    }

    fn decode_details(&self, json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        let wire: ProbeDetailsWire = serde_json::from_str(json).map_err(|err| {
            Error::new(
                ErrorCode::Internal,
                format!("could not read this operation's details record: {err}"),
            )
        })?;
        Ok(Box::new(ProbeDetails::from(wire)))
    }
}

/// Generic over the pattern rather than over one kind: this compiles only
/// if a state type names its record and that record satisfies every
/// bound [`OperationDetails`] imposes.
fn round_trip_details<S: DetailedOperationState>(details: S::Details) -> S::Details {
    details
}

#[test]
fn a_state_type_can_name_its_details_record() {
    let details = ProbeDetails {
        artifact: "the notes, the invoice, the address".to_owned(),
        settled_at: None,
    };
    let same = round_trip_details::<ProbeState>(details.clone());
    assert_eq!(same, details);
    // The record survives the transition it describes: the field fills
    // in once and the rest is untouched.
    let settled = ProbeDetails {
        settled_at: Some(Timestamp::from_epoch_millis(1)),
        ..details.clone()
    };
    assert_eq!(settled.artifact, details.artifact);
    assert_ne!(settled, details);
}

#[test]
fn probe_state_finality_is_unaffected_by_having_details() {
    assert!(!ProbeState::Running.is_final());
    assert!(ProbeState::Done.is_final());
}

#[test]
fn a_probe_driver_refuses_a_state_it_did_not_write() {
    let driver = ScriptedDriver::new(vec![]);
    let err = driver
        .decode_state("\"Elsewhere\"")
        .expect_err("no variant is named Elsewhere");
    assert_eq!(err.code, ErrorCode::Internal);
}

#[test]
fn raw_operation_kind_keeps_the_persisted_discriminator() {
    let raw = RawOperationKind {
        kind: "mint_spend_oob".to_owned(),
        module: Some("mint".to_owned()),
        schema_version: Some(4),
    };
    assert_eq!(raw.kind, "mint_spend_oob");
    assert_eq!(raw.module.as_deref(), Some("mint"));
    assert_eq!(raw.schema_version, Some(4));
    // The whole reason this type exists is that a log line can name what
    // was not understood, so the tag has to survive `Debug`.
    assert!(format!("{raw:?}").contains("mint_spend_oob"));
}

#[test]
fn raw_operation_kind_distinguishes_schema_versions() {
    let at_three = RawOperationKind {
        kind: "wallet_deposit".to_owned(),
        module: Some("wallet".to_owned()),
        schema_version: Some(3),
    };
    let at_four = RawOperationKind {
        schema_version: Some(4),
        ..at_three.clone()
    };
    assert_ne!(at_three, at_four);
    assert_eq!(at_three, at_three.clone());
}

#[test]
fn raw_operation_kind_tolerates_a_record_that_names_no_module_or_version() {
    let bare = RawOperationKind {
        kind: "something_this_build_never_heard_of".to_owned(),
        module: None,
        schema_version: None,
    };
    assert_eq!(bare.module, None);
    assert_eq!(bare.schema_version, None);
}

/// Every kind this build knows, in the order [`AnyOperation`] declares
/// its accessors.
const KNOWN_KINDS: &[OperationKind] = &[
    OperationKind::EcashSend,
    OperationKind::EcashReceive,
    OperationKind::LnSend,
    OperationKind::LnReceive,
    OperationKind::OnchainSend,
    OperationKind::OnchainReceive,
    OperationKind::Recovery,
    #[cfg(feature = "multisig")]
    OperationKind::MultisigDeposit,
    #[cfg(feature = "multisig")]
    OperationKind::MultisigTransfer,
    #[cfg(feature = "multisig")]
    OperationKind::MultisigSweep,
];

/// A raw record carrying the given tag and schema version.
///
/// The tag never feeds the decision, [`OperationKind`] is this crate's
/// reading of it, and is passed separately, but it does feed the error
/// message, so the tests use realistic ones.
fn recorded(tag: &str, schema_version: Option<u32>) -> RawOperationKind {
    RawOperationKind {
        kind: tag.to_owned(),
        module: Some("mint".to_owned()),
        schema_version,
    }
}

#[test]
fn every_known_kind_has_an_accessor() {
    // Naming each accessor without calling it: this compiles only if the
    // accessor exists, so a kind added to `KNOWN_KINDS` without one is
    // caught here rather than reported as supported on a guess.
    let _: fn(&AnyOperation) -> Option<Operation<EcashSendState>> = AnyOperation::as_ecash_send;
    let _: fn(&AnyOperation) -> Option<Operation<EcashReceiveState>> =
        AnyOperation::as_ecash_receive;
    let _: fn(&AnyOperation) -> Option<Operation<LnSendState>> = AnyOperation::as_ln_send;
    let _: fn(&AnyOperation) -> Option<Operation<LnReceiveState>> = AnyOperation::as_ln_receive;
    let _: fn(&AnyOperation) -> Option<Operation<OnchainSendState>> = AnyOperation::as_onchain_send;
    let _: fn(&AnyOperation) -> Option<Operation<OnchainReceiveState>> =
        AnyOperation::as_onchain_receive;
    let _: fn(&AnyOperation) -> Option<Operation<RecoveryState>> = AnyOperation::as_recovery;
    #[cfg(feature = "multisig")]
    {
        let _: fn(&AnyOperation) -> Option<Operation<MultisigDepositState>> =
            AnyOperation::as_multisig_deposit;
        let _: fn(&AnyOperation) -> Option<Operation<MultisigTransferState>> =
            AnyOperation::as_multisig_transfer;
        let _: fn(&AnyOperation) -> Option<Operation<MultisigSweepState>> =
            AnyOperation::as_multisig_sweep;
    }
    // And every one of them is a real kind, never the reading of one.
    for &kind in KNOWN_KINDS {
        assert_ne!(kind, OperationKind::Unknown);
    }
}

#[test]
fn a_kind_this_build_knows_is_supported_at_or_below_its_schema() {
    for &kind in KNOWN_KINDS {
        for schema_version in [None, Some(0), Some(READABLE_STATE_SCHEMA)] {
            let raw = recorded("mint_spend_oob", schema_version);
            assert_eq!(
                support_of(kind, &raw),
                OperationSupport::Observable,
                "{kind:?} at {schema_version:?}",
            );
            assert_eq!(supported_kind_of(kind, &raw).map_err(|e| e.code), Ok(kind));
        }
    }
}

#[test]
fn an_unknown_record_is_unsupported_and_never_answers_ok() {
    let raw = recorded("something_this_build_never_heard_of", Some(9));
    assert_eq!(
        support_of(OperationKind::Unknown, &raw),
        OperationSupport::UnknownKind
    );
    let err = supported_kind_of(OperationKind::Unknown, &raw)
        .expect_err("an uninterpretable record must not report a supported kind");
    assert_eq!(err.code, ErrorCode::UnsupportedOperation);
    // The message has to name the record, or a bug report cannot.
    assert!(err.message.contains("something_this_build_never_heard_of"));
    assert!(err.message.contains("does not recognise"));
}

#[test]
fn a_state_schema_newer_than_this_build_reads_is_unsupported() {
    let newer = READABLE_STATE_SCHEMA + 1;
    for &kind in KNOWN_KINDS {
        let raw = recorded("mint_spend_oob", Some(newer));
        // The kind guard alone would have passed this: the discriminator
        // is one this build has always known.
        assert_eq!(
            support_of(kind, &raw),
            OperationSupport::StateSchemaTooNew,
            "{kind:?} at schema {newer}",
        );
        let err = supported_kind_of(kind, &raw)
            .expect_err("a state this build cannot read must not report a supported kind");
        assert_eq!(err.code, ErrorCode::UnsupportedOperation);
        // Both halves of "what happened": what was written, and what this
        // build reads.
        assert!(err.message.contains(&format!("schema version {newer}")));
        assert!(
            err.message
                .contains(&format!("up to {}", kind.readable_state_schema()))
        );
    }
}

#[test]
fn the_error_names_the_module_when_the_record_does() {
    let with_module = recorded("wallet_deposit", Some(READABLE_STATE_SCHEMA + 1));
    let err = supported_kind_of(OperationKind::OnchainReceive, &with_module)
        .expect_err("newer schema is unsupported");
    assert!(err.message.contains("wallet_deposit"));
    assert!(err.message.contains("mint"));

    let bare = RawOperationKind {
        kind: "wallet_deposit".to_owned(),
        module: None,
        schema_version: None,
    };
    // No module and no version recorded is not a failure to read either,
    // so nothing rules the record out.
    assert_eq!(
        support_of(OperationKind::OnchainReceive, &bare),
        OperationSupport::Observable
    );
}

#[test]
fn every_reason_is_a_distinct_answer() {
    let reasons = [
        OperationSupport::Observable,
        OperationSupport::UnknownKind,
        OperationSupport::StateSchemaTooNew,
    ];
    for (index, reason) in reasons.iter().enumerate() {
        for other in &reasons[index + 1..] {
            assert_ne!(reason, other);
        }
        // Each has to survive `Debug`: these end up in log lines and bug
        // reports, which is the whole reason they are separate variants.
        assert!(!format!("{reason:?}").is_empty());
    }
}

#[test]
fn unknown_reads_no_state_schema_at_all() {
    assert_eq!(OperationKind::Unknown.readable_state_schema(), 0);
}

/// A type-erased handle over a record with the given tag, module and schema version.
///
/// `AnyOperation::from_record` is a pure wrapper over a record that has already been read, so
/// it never writes storage; but the typed accessors it hands back reload from storage on
/// every call (`Operation::state`, for instance), so the record has to actually be persisted
/// here first.
#[tokio::test(flavor = "multi_thread")]
async fn an_operation_handle_never_prints_the_details_record() {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    // A details record can carry bearer notes, and `AnyOperation`'s `Debug` reaches the
    // stored record through the handle it wraps.
    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let id = UpstreamOperationId([5u8; 32]);
    let record = OperationRecord {
        schema_version: 1,
        kind: kinds::ECASH_SEND.to_owned(),
        module: "mint".to_owned(),
        created_at: 1_700_000_000_000,
        details: "{\"notes\":\"SENTINEL_NOTES\"}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: Some("{\"refund\":\"SENTINEL_FINAL\"}".to_owned()),
    };
    let db = federation.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&crate::db::OperationRecordKey(id), &record)
        .await;
    dbtx.commit_tx().await;
    let any = AnyOperation::from_record(Arc::new(OperationInner {
        federation,
        id,
        record,
    }));
    let rendered = format!("{any:?}");
    assert!(!rendered.contains("SENTINEL"), "{rendered}");
    assert!(rendered.contains("<redacted>"), "{rendered}");
    let typed = any.as_ecash_send().expect("this build reads ecash sends");
    let rendered = format!("{typed:?} {:?}", typed.updates());
    assert!(!rendered.contains("SENTINEL"), "{rendered}");
}

async fn any_operation(kind: &str, module: &str, schema_version: u32) -> AnyOperation {
    use fedimint_core::db::IDatabaseTransactionOpsCoreTyped;

    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    let id = UpstreamOperationId([5u8; 32]);
    let record = OperationRecord {
        schema_version,
        kind: kind.to_owned(),
        module: module.to_owned(),
        created_at: 1_700_000_000_000,
        details: "{}".to_owned(),
        phase: None,
        cancel_requested_at: None,
        final_state: None,
    };
    let db = federation.db();
    let mut dbtx = db.begin_transaction().await;
    dbtx.insert_entry(&crate::db::OperationRecordKey(id), &record)
        .await;
    dbtx.commit_tx().await;
    AnyOperation::from_record(Arc::new(OperationInner {
        federation,
        id,
        record,
    }))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_this_build_knows_becomes_a_typed_handle() {
    let any = any_operation(kinds::ECASH_SEND, "mint", READABLE_STATE_SCHEMA).await;
    assert_eq!(any.kind(), OperationKind::EcashSend);
    assert_eq!(any.support(), OperationSupport::Observable);
    assert_eq!(
        any.supported_kind().expect("supported"),
        OperationKind::EcashSend
    );
    assert_eq!(
        any.id(),
        crate::OperationId::from_upstream(UpstreamOperationId([5u8; 32]))
    );
    let typed = any
        .as_ecash_send()
        .expect("the kind matches and is supported");
    assert_eq!(typed.id(), any.id());
    #[cfg(feature = "v1-modules")]
    assert_eq!(
        typed.state().await.expect("state"),
        EcashSendState::Redeemed
    );
    // A record the v1 mint wrote reads, in a build without it, as one of a module this build
    // does not know.
    #[cfg(not(feature = "v1-modules"))]
    assert_eq!(
        typed.state().await.expect_err("no v1 mint").code,
        ErrorCode::Internal
    );
    // And only that one: the accessors do not guess.
    assert!(any.as_ecash_receive().is_none());
    assert!(any.as_ln_send().is_none());
    assert!(any.as_ln_receive().is_none());
    assert!(any.as_onchain_send().is_none());
    assert!(any.as_onchain_receive().is_none());
    assert!(any.as_recovery().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tag_this_build_does_not_know_is_reported_rather_than_refused() {
    let any = any_operation("something_else", "mint", 1).await;
    assert_eq!(any.kind(), OperationKind::Unknown);
    assert_eq!(any.support(), OperationSupport::UnknownKind);
    assert!(any.supported_kind().is_err());
    assert!(any.as_ecash_send().is_none());
    // The record still says what it says, which is the whole point of keeping it readable.
    assert_eq!(any.raw_kind().kind, "something_else");
    assert_eq!(any.raw_kind().module.as_deref(), Some("mint"));
    assert_eq!(any.raw_kind().schema_version, Some(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_schema_newer_than_this_build_reads_yields_no_handle() {
    let any = any_operation(kinds::ECASH_SEND, "mint", READABLE_STATE_SCHEMA + 1).await;
    // It still knows what it is; it just cannot act on it.
    assert_eq!(any.kind(), OperationKind::EcashSend);
    assert_eq!(any.support(), OperationSupport::StateSchemaTooNew);
    assert!(any.as_ecash_send().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_with_no_module_marker_reports_none_rather_than_an_empty_name() {
    let any = any_operation(kinds::RECOVERY, "", READABLE_STATE_SCHEMA).await;
    assert_eq!(any.kind(), OperationKind::Recovery);
    assert_eq!(any.raw_kind().module, None);
}

#[test]
fn every_tag_this_build_writes_reads_back_as_its_kind() {
    // `kinds::ALL` and `KNOWN_KINDS` are declared in the same order as the `as_*`
    // accessors, so zipping them pairs each tag with the kind it must read back as.
    for (&tag, &kind) in kinds::ALL.iter().zip(KNOWN_KINDS) {
        assert_eq!(kind_of_tag(tag), kind, "{tag}");
    }
    // A module kind is not a kind tag: a record backfilled from a log entry this build
    // cannot place reads back as unknown, which is exactly what makes it observable
    // without being actionable.
    assert_eq!(kind_of_tag("mint"), OperationKind::Unknown);
    assert_eq!(kind_of_tag(""), OperationKind::Unknown);
    // Every tag is distinct, or two kinds would collide in storage.
    let mut tags = kinds::ALL.to_vec();
    tags.sort_unstable();
    tags.dedup();
    assert_eq!(tags.len(), kinds::ALL.len());
}

#[test]
fn every_kind_this_build_writes_has_a_driver_and_reads_observable() {
    // This is `support`'s exactness claim, checked directly: every tag this build ever
    // writes reads back as a known kind, that kind has a driver, and a record of it at the
    // schema version this build writes reads `Observable`.
    for &tag in kinds::ALL {
        let kind = kind_of_tag(tag);
        assert_ne!(kind, OperationKind::Unknown, "{tag}");
        assert!(driver_for(kind).is_some(), "{tag}");
        let raw = RawOperationKind {
            kind: tag.to_owned(),
            module: None,
            schema_version: Some(kind.readable_state_schema()),
        };
        assert_eq!(
            support_of(kind, &raw),
            OperationSupport::Observable,
            "{tag}"
        );
    }
    // The one kind this claim does not cover, because it names no driver by design.
    assert!(driver_for(OperationKind::Unknown).is_none());
}

#[test]
fn a_driver_is_shareable_on_the_targets_that_have_threads() {
    // The crate promises `Operation` is `Send + Sync` on native targets
    // (`lib.rs:281-293`), and the driver is inside it, so the bound has to hold here.
    #[cfg(not(target_family = "wasm"))]
    fn assert_send_sync<T: Send + Sync>() {}
    #[cfg(not(target_family = "wasm"))]
    assert_send_sync::<Arc<dyn Driver<ProbeState>>>();
}

/// A probe operation over a fresh in-memory namespace, observed through `driver`.
async fn probe_operation_with(driver: Arc<dyn Driver<ProbeState>>) -> Operation<ProbeState> {
    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db, true);
    federation
        .create_operation(
            UpstreamOperationId([5u8; 32]),
            "probe",
            "probe_module",
            &ProbeDetailsWire::from(&probe_details()),
            driver,
        )
        .await
        .expect("creating an operation over an empty namespace cannot fail")
}

/// A probe operation whose subscriptions replay `scripts` in order.
///
/// Returns the driver too, so a test can change what `current` reports and count
/// subscriptions.
async fn probe_operation(
    scripts: Vec<Vec<Result<ProbeState>>>,
) -> (Arc<ScriptedDriver>, Operation<ProbeState>) {
    let driver = ScriptedDriver::new(scripts);
    let operation = probe_operation_with(driver.clone() as Arc<dyn Driver<ProbeState>>).await;
    (driver, operation)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_handle_reports_the_id_it_was_created_with() {
    let (_driver, operation) = probe_operation(vec![]).await;
    assert_eq!(
        operation.id(),
        crate::OperationId::from_upstream(UpstreamOperationId([5u8; 32]))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn state_reports_what_the_driver_reports_now() {
    let (driver, operation) = probe_operation(vec![]).await;
    assert_eq!(operation.state().await.expect("state"), ProbeState::Running);
    driver.set_current(ProbeState::Done);
    assert_eq!(operation.state().await.expect("state"), ProbeState::Done);
}

#[tokio::test(flavor = "multi_thread")]
async fn state_records_a_final_state_the_first_time_it_sees_one() {
    let (driver, operation) = probe_operation(vec![]).await;
    assert_eq!(
        operation.inner.reload().await.expect("record").final_state,
        None
    );
    driver.set_current(ProbeState::Done);
    operation.state().await.expect("state");
    assert_eq!(
        operation.inner.reload().await.expect("record").final_state,
        Some("\"Done\"".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn details_return_the_record_written_when_the_operation_was_created() {
    let (_driver, operation) = probe_operation(vec![]).await;
    assert_eq!(operation.details().await.expect("details"), probe_details());
    // Twice, with the same answer: a details record is not consumed by reading it.
    assert_eq!(operation.details().await.expect("details"), probe_details());
}

#[tokio::test(flavor = "multi_thread")]
async fn every_fallible_call_on_a_closed_federation_says_so() {
    let (_driver, live) = probe_operation(vec![]).await;
    // The same record, reached through a federation that has since been closed.
    let closed = FederationInner::detached(live.inner.federation.db(), false);
    let operation = Operation::attach(
        Arc::new(OperationInner {
            federation: closed,
            id: live.inner.id,
            record: live.inner.record.clone(),
        }),
        ScriptedDriver::new(vec![]) as Arc<dyn Driver<ProbeState>>,
    );
    assert_eq!(
        operation.state().await.expect_err("closed").code,
        ErrorCode::FederationClosed
    );
    assert_eq!(
        operation.details().await.expect_err("closed").code,
        ErrorCode::FederationClosed
    );
}

#[test]
fn this_build_observes_the_kinds_it_has_a_driver_for_and_no_others() {
    // Ecash, lightning, on-chain and recovery are all real drivers now: every kind but
    // `Unknown` has one.
    assert!(matches!(
        driver_for(OperationKind::EcashSend),
        Some(ErasedDriver::EcashSend(_))
    ));
    assert!(matches!(
        driver_for(OperationKind::EcashReceive),
        Some(ErasedDriver::EcashReceive(_))
    ));
    assert!(matches!(
        driver_for(OperationKind::LnSend),
        Some(ErasedDriver::LnSend(_))
    ));
    assert!(matches!(
        driver_for(OperationKind::LnReceive),
        Some(ErasedDriver::LnReceive(_))
    ));
    assert!(matches!(
        driver_for(OperationKind::OnchainSend),
        Some(ErasedDriver::OnchainSend(_))
    ));
    assert!(matches!(
        driver_for(OperationKind::OnchainReceive),
        Some(ErasedDriver::OnchainReceive(_))
    ));
    assert!(matches!(
        driver_for(OperationKind::Recovery),
        Some(ErasedDriver::Recovery(_))
    ));
    // The one kind this build does not know how to observe.
    assert!(driver_for(OperationKind::Unknown).is_none());
    // Backfillers are a list rather than a lookup: one is asked about an upstream module
    // kind, and one module kind can produce several of the SDK's kinds.
    let backfillers = backfillers();
    assert_eq!(backfillers.len(), 4);
    assert!(backfillers.iter().any(|b| {
        b.backfill(
            UpstreamOperationId([0u8; 32]),
            "probe_module",
            &serde_json::Value::Null,
            0,
        )
        .is_some()
    }));
    assert!(backfillers.iter().all(|b| {
        b.backfill(
            UpstreamOperationId([0u8; 32]),
            "unknown_module",
            &serde_json::Value::Null,
            0,
        )
        .is_none()
    }));
}

#[cfg(feature = "v1-modules")]
#[test]
fn ecash_backfiller_reconstructs_spend_oob_and_reissuance_entries() {
    // Real `SpendOOB`/`Reissuance` meta, not a stand-in shape: this is what
    // `EcashBackfiller` actually has to parse off the upstream mint module's own
    // operation log, so the test builds the same upstream type and serializes it
    // the same way, rather than hand-writing JSON that could drift from it.
    const TOKEN: &str = "AgEEKioqKgBVAf0D6AGl3T66ytG8SL2HGO7VqNodaPkTI77yhIrE-i5vju1xDzF4_UrvBHzCNOaxEnCG8zzECLOYGHgdlSFHU2DeayBfMyjkkKbZnV4lU6RVMgfIvQ==";
    let oob_notes: fedimint_mint_client::OOBNotes = TOKEN.parse().expect("a valid ecash token");
    let requested_amount = fedimint_core::Amount::from_msats(750);

    let spend_meta = fedimint_mint_client::MintOperationMeta {
        variant: fedimint_mint_client::MintOperationMetaVariant::SpendOOB {
            requested_amount,
            oob_notes: oob_notes.clone(),
            no_timeout: false,
        },
        amount: oob_notes.total_amount(),
        extra_meta: serde_json::Value::Null,
    };
    let spend_json = serde_json::to_value(&spend_meta).expect("serializes");

    let backfiller = EcashBackfiller;
    let backfilled = backfiller
        .backfill(UpstreamOperationId([0u8; 32]), "mint", &spend_json, 0)
        .expect("claims a SpendOOB entry under the mint module kind");
    assert_eq!(backfilled.kind, kinds::ECASH_SEND);
    let wire: crate::ecash::EcashSendDetailsWire =
        serde_json::from_str(&backfilled.details).expect("valid wire json");
    assert_eq!(wire.notes, oob_notes.to_string());
    assert_eq!(wire.requested_amount_msats, 750);
    assert_eq!(wire.notes_value_msats, oob_notes.total_amount().msats);

    // Internal mint self-reissuances without facade marker are ignored to
    // avoid misclassifying change-making as user receive operations.
    let internal_reissue_meta = fedimint_mint_client::MintOperationMeta {
        variant: fedimint_mint_client::MintOperationMetaVariant::Reissuance {
            legacy_out_point: None,
            txid: None,
            out_point_indices: vec![0],
        },
        amount: fedimint_core::Amount::from_msats(1_000),
        extra_meta: serde_json::Value::Null,
    };
    let internal_reissue_json = serde_json::to_value(&internal_reissue_meta).expect("serializes");
    assert!(
        backfiller
            .backfill(
                UpstreamOperationId([0u8; 32]),
                "mint",
                &internal_reissue_json,
                0
            )
            .is_none()
    );

    // Legitimate v1 receive marked with facade marker
    let reissue_meta = fedimint_mint_client::MintOperationMeta {
        variant: fedimint_mint_client::MintOperationMetaVariant::Reissuance {
            legacy_out_point: None,
            txid: None,
            out_point_indices: vec![0],
        },
        amount: fedimint_core::Amount::from_msats(1_000),
        extra_meta: serde_json::json!({
            "facade": "ecash_receive",
        }),
    };
    let reissue_json = serde_json::to_value(&reissue_meta).expect("serializes");
    let backfilled = backfiller
        .backfill(UpstreamOperationId([0u8; 32]), "mint", &reissue_json, 0)
        .expect("claims a Reissuance entry under the mint module kind when marked");
    assert_eq!(backfilled.kind, kinds::ECASH_RECEIVE);
    let wire: crate::ecash::EcashReceiveDetailsWire =
        serde_json::from_str(&backfilled.details).expect("valid wire json");
    assert_eq!(wire.notes, None);
    assert_eq!(wire.notes_value_msats, 1_000);

    // A module kind this backfiller does not own claims nothing, even with a
    // shape it would otherwise recognise.
    assert!(
        backfiller
            .backfill(UpstreamOperationId([0u8; 32]), "wallet", &spend_json, 0)
            .is_none()
    );
}

/// A mintv2 note of the given denomination, signed by no federation: the
/// signature is the BLS12-381 G1 generator, a valid curve point.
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

#[test]
fn ecash_backfiller_reconstructs_mintv2_send_and_receive_entries() {
    let backfiller = EcashBackfiller;

    // mintv2 Send: the notes are already out of the balance by the time this log entry
    // exists at all, so a crash before the SDK's own record was written must not leave them
    // unrecoverable. `EcashSendDriver` resolves the actual outcome (redeemed / reclaimed)
    // itself, from this same rebuilt record, once past `reclaim_at`.
    let v2_ecash =
        fedimint_mintv2_client::ECash::new(fedimint_core::config::FederationId::dummy(), vec![]);
    let v2_ecash_encoded =
        fedimint_core::base32::encode_prefixed(fedimint_core::base32::FEDIMINT_PREFIX, &v2_ecash);
    let mintv2_send = fedimint_mintv2_client::MintOperationMeta::Send {
        ecash: v2_ecash_encoded.clone(),
        custom_meta: serde_json::json!({
            "requested_amount_msats": 700u64,
            "fee_msats": 50u64,
            "reclaim_at_epoch_ms": 1_700_100_000_000u64,
        }),
    };
    let mintv2_send_json = serde_json::to_value(&mintv2_send).expect("serializes");
    let backfilled = backfiller
        .backfill(
            UpstreamOperationId([0u8; 32]),
            "mintv2",
            &mintv2_send_json,
            9,
        )
        .expect("claims a Send entry under the mintv2 module kind");
    assert_eq!(backfilled.kind, kinds::ECASH_SEND);
    let wire: crate::ecash::EcashSendDetailsWire =
        serde_json::from_str(&backfilled.details).expect("valid wire json");
    assert_eq!(wire.notes, v2_ecash_encoded);
    // The copy's requested amount is honoured; the notes' own value (zero, for this empty
    // fixture) is what `notes_value_msats` reports regardless.
    assert_eq!(wire.requested_amount_msats, 700);
    assert_eq!(wire.notes_value_msats, 0);
    assert_eq!(wire.fee_msats, 50);
    assert_eq!(wire.reclaim_at_epoch_ms, 1_700_100_000_000);

    // No copy at all (an entry this SDK did not create): still recovered, honestly, with the
    // reclaim deadline defaulting to already-due rather than presumed still pending.
    let mintv2_send_no_copy = fedimint_mintv2_client::MintOperationMeta::Send {
        ecash: v2_ecash_encoded.clone(),
        custom_meta: serde_json::Value::Null,
    };
    let mintv2_send_no_copy_json = serde_json::to_value(&mintv2_send_no_copy).expect("serializes");
    let backfilled = backfiller
        .backfill(
            UpstreamOperationId([0u8; 32]),
            "mintv2",
            &mintv2_send_no_copy_json,
            9,
        )
        .expect("claims a Send entry even with no SDK copy");
    let wire: crate::ecash::EcashSendDetailsWire =
        serde_json::from_str(&backfilled.details).expect("valid wire json");
    assert_eq!(wire.reclaim_at_epoch_ms, 0);
    assert_eq!(wire.created_at_epoch_ms, 9);

    // mintv2 Send with unparseable notes still returns None: there is nothing to recover.
    let unparseable_send = fedimint_mintv2_client::MintOperationMeta::Send {
        ecash: "not_valid_notes".to_string(),
        custom_meta: serde_json::Value::Null,
    };
    let unparseable_send_json = serde_json::to_value(&unparseable_send).expect("serializes");
    assert!(
        backfiller
            .backfill(
                UpstreamOperationId([0u8; 32]),
                "mintv2",
                &unparseable_send_json,
                0
            )
            .is_none()
    );

    // mintv2 Receive
    let txid: fedimint_core::TransactionId =
        "0000000000000000000000000000000000000000000000000000000000000000"
            .parse()
            .expect("valid txid");
    let outpoint_range = fedimint_core::OutPointRange::new_single(txid, 0).expect("valid range");
    let mintv2_receive = fedimint_mintv2_client::MintOperationMeta::Receive {
        change_outpoint_range: outpoint_range,
        ecash: "dummy_receive_notes".to_string(),
        custom_meta: serde_json::json!({
            "facade": crate::ecash::FACADE_ECASH_RECEIVE,
            "notes_value_msats": 2_000u64,
            "fee_msats": 100u64,
            "net_credit_msats": 1_900u64,
        }),
    };
    let mintv2_receive_json = serde_json::to_value(&mintv2_receive).expect("serializes");
    let backfilled_v2_receive = backfiller
        .backfill(
            UpstreamOperationId([0u8; 32]),
            "mintv2",
            &mintv2_receive_json,
            0,
        )
        .expect("claims a Receive entry under mintv2");
    assert_eq!(backfilled_v2_receive.kind, kinds::ECASH_RECEIVE);
    let wire_recv: crate::ecash::EcashReceiveDetailsWire =
        serde_json::from_str(&backfilled_v2_receive.details).expect("valid wire json");
    // Non-v1 ecash strings stay None so decode_details does not fail on them
    assert_eq!(wire_recv.notes, None);
    assert_eq!(wire_recv.notes_value_msats, 2_000);
    assert_eq!(wire_recv.fee_msats, 100);
    assert_eq!(wire_recv.net_credit_msats, 1_900);
    let details: crate::ecash::EcashReceiveDetails = wire_recv
        .try_into()
        .expect("decodes cleanly with notes = None");
    assert_eq!(details.notes, None);
    assert_eq!(details.notes_value.msats(), 2_000);

    // A receive of a token whose value does not fit in an amount (a Denomination(64)
    // note): `Notes` refuses it, so the rebuilt record must not sum its notes either,
    // and falls back to the recorded value.
    let overflowing_receive = fedimint_mintv2_client::MintOperationMeta::Receive {
        change_outpoint_range: outpoint_range,
        ecash: fedimint_core::base32::encode_prefixed(
            fedimint_core::base32::FEDIMINT_PREFIX,
            &fedimint_mintv2_client::ECash::new(
                fedimint_core::config::FederationId::dummy(),
                vec![forged_mintv2_note(64)],
            ),
        ),
        custom_meta: serde_json::json!({
            "facade": crate::ecash::FACADE_ECASH_RECEIVE,
            "notes_value_msats": 3_000u64,
        }),
    };
    let overflowing_receive_json = serde_json::to_value(&overflowing_receive).expect("serializes");
    let backfilled = backfiller
        .backfill(
            UpstreamOperationId([0u8; 32]),
            "mintv2",
            &overflowing_receive_json,
            0,
        )
        .expect("claims a Receive entry even for a token Notes refuses");
    let wire: crate::ecash::EcashReceiveDetailsWire =
        serde_json::from_str(&backfilled.details).expect("valid wire json");
    assert_eq!(wire.notes, None);
    assert_eq!(wire.notes_value_msats, 3_000);

    // The send driver's own reclaim submits a real mintv2 Receive. It settles an
    // ECASH_SEND as Canceled and is not an incoming receive, so it must never be rebuilt
    // as one: doing so would report the same money twice in history.
    let mintv2_reclaim = fedimint_mintv2_client::MintOperationMeta::Receive {
        change_outpoint_range: outpoint_range,
        ecash: "dummy_receive_notes".to_string(),
        custom_meta: serde_json::json!({
            "facade": crate::ecash::FACADE_ECASH_SEND_RECLAIM,
        }),
    };
    let mintv2_reclaim_json = serde_json::to_value(&mintv2_reclaim).expect("serializes");
    assert!(
        backfiller
            .backfill(
                UpstreamOperationId([0u8; 32]),
                "mintv2",
                &mintv2_reclaim_json,
                0
            )
            .is_none(),
        "an internal send-reclaim receive must not become a user-facing ecash receive",
    );

    // Same for a Receive carrying no facade marker at all: this facade did not create it,
    // so it is left unclaimed rather than guessed at.
    let mintv2_unmarked = fedimint_mintv2_client::MintOperationMeta::Receive {
        change_outpoint_range: outpoint_range,
        ecash: "dummy_receive_notes".to_string(),
        custom_meta: serde_json::Value::Null,
    };
    let mintv2_unmarked_json = serde_json::to_value(&mintv2_unmarked).expect("serializes");
    assert!(
        backfiller
            .backfill(
                UpstreamOperationId([0u8; 32]),
                "mintv2",
                &mintv2_unmarked_json,
                0
            )
            .is_none()
    );

    // mintv2 internal Reissue is ignored
    let mintv2_reissue = fedimint_mintv2_client::MintOperationMeta::Reissue {
        change_outpoint_range: outpoint_range,
        amount: fedimint_core::Amount::from_msats(500),
        custom_meta: serde_json::Value::Null,
    };
    let mintv2_reissue_json = serde_json::to_value(&mintv2_reissue).expect("serializes");
    assert!(
        backfiller
            .backfill(
                UpstreamOperationId([0u8; 32]),
                "mintv2",
                &mintv2_reissue_json,
                0
            )
            .is_none()
    );

    // A module kind this backfiller does not own claims nothing, even with a
    // shape it would otherwise recognise.
    assert!(
        backfiller
            .backfill(
                UpstreamOperationId([0u8; 32]),
                "walletv2",
                &mintv2_send_json,
                0
            )
            .is_none()
    );
}

#[cfg(feature = "v1-modules")]
#[test]
fn ecash_backfiller_restores_quote_terms_and_receive_details_from_extra_meta() {
    const TOKEN: &str = "AgEEKioqKgBVAf0D6AGl3T66ytG8SL2HGO7VqNodaPkTI77yhIrE-i5vju1xDzF4_UrvBHzCNOaxEnCG8zzECLOYGHgdlSFHU2DeayBfMyjkkKbZnV4lU6RVMgfIvQ==";
    let oob_notes: fedimint_mint_client::OOBNotes = TOKEN.parse().expect("a valid ecash token");

    let spend_meta = fedimint_mint_client::MintOperationMeta {
        variant: fedimint_mint_client::MintOperationMetaVariant::SpendOOB {
            requested_amount: fedimint_core::Amount::from_msats(1_000),
            oob_notes: oob_notes.clone(),
            no_timeout: false,
        },
        amount: oob_notes.total_amount(),
        extra_meta: serde_json::json!({
            "requested_amount_msats": 700u64,
            "notes_value_msats": 1_000u64,
            "fee_msats": 50u64,
            "created_at_epoch_ms": 1_700_000_000_000u64,
            "reclaim_at_epoch_ms": 1_700_086_400_000u64,
        }),
    };
    let spend_json = serde_json::to_value(&spend_meta).expect("serializes");

    let backfiller = EcashBackfiller;
    let backfilled = backfiller
        .backfill(UpstreamOperationId([0u8; 32]), "mint", &spend_json, 0)
        .expect("claims SpendOOB");
    let wire: crate::ecash::EcashSendDetailsWire =
        serde_json::from_str(&backfilled.details).expect("valid wire json");
    assert_eq!(wire.requested_amount_msats, 700);
    assert_eq!(wire.notes_value_msats, 1_000);
    assert_eq!(wire.fee_msats, 50);
    assert_eq!(wire.total_debited_msats, 1_050);
    assert_eq!(wire.created_at_epoch_ms, 1_700_000_000_000);
    assert_eq!(wire.reclaim_at_epoch_ms, 1_700_086_400_000);

    let reissue_meta = fedimint_mint_client::MintOperationMeta {
        variant: fedimint_mint_client::MintOperationMetaVariant::Reissuance {
            legacy_out_point: None,
            txid: None,
            out_point_indices: vec![0],
        },
        amount: fedimint_core::Amount::from_msats(1_000),
        extra_meta: serde_json::json!({
            "facade": "ecash_receive",
            "notes_value_msats": 1_000u64,
            "fee_msats": 25u64,
            "net_credit_msats": 975u64,
            "created_at_epoch_ms": 1_700_000_000_000u64,
        }),
    };
    let reissue_json = serde_json::to_value(&reissue_meta).expect("serializes");
    let backfilled = backfiller
        .backfill(UpstreamOperationId([0u8; 32]), "mint", &reissue_json, 0)
        .expect("claims Reissuance");
    let wire: crate::ecash::EcashReceiveDetailsWire =
        serde_json::from_str(&backfilled.details).expect("valid wire json");
    assert_eq!(wire.notes_value_msats, 1_000);
    assert_eq!(wire.fee_msats, 25);
    assert_eq!(wire.net_credit_msats, 975);
    assert_eq!(wire.created_at_epoch_ms, 1_700_000_000_000);
}

/// A driver whose one subscription is fed by hand, for the timing the scripted driver
/// cannot express: a state that arrives while nobody is awaiting.
struct ChannelDriver {
    stream: std::sync::Mutex<Option<BoxStream<'static, Result<ProbeState>>>>,
}

impl ChannelDriver {
    /// A driver and the sender that feeds its one subscription.
    fn new() -> (
        Arc<ChannelDriver>,
        futures::channel::mpsc::UnboundedSender<Result<ProbeState>>,
    ) {
        let (sender, receiver) = futures::channel::mpsc::unbounded();
        let driver = ChannelDriver {
            stream: std::sync::Mutex::new(Some(Box::pin(receiver) as BoxStream<'static, _>)),
        };
        (Arc::new(driver), sender)
    }
}

impl Driver<ProbeState> for ChannelDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<ProbeState>> {
        Box::pin(async { Ok(ProbeState::Running) })
    }

    fn subscribe<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<ProbeState>>>> {
        Box::pin(async move {
            let stream = self
                .stream
                .lock()
                .expect("test mutex is never poisoned")
                .take();
            Ok(stream.unwrap_or_else(|| Box::pin(futures::stream::empty())))
        })
    }

    fn same_state(&self, previous: &ProbeState, next: &ProbeState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &ProbeState) -> Result<String> {
        Ok(format!("{state:?}"))
    }

    fn decode_state(&self, encoded: &str) -> Result<ProbeState> {
        decode_probe_state(encoded)
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(
            ErrorCode::Internal,
            "the channel probe has no details",
        ))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_next_yields_the_current_state_without_waiting() {
    use futures::FutureExt;

    let (_driver, operation) = probe_operation(vec![vec![Ok(ProbeState::Running)]]).await;
    let mut updates = operation.updates();
    assert_eq!(
        updates
            .next()
            .now_or_never()
            .expect("the current state is available at once")
            .expect("next"),
        Some(ProbeState::Running)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_state_is_handed_out_only_once() {
    // Two upstream events that mean the same thing here: the mappings are many-to-one, so
    // this is the normal case rather than a defect in a driver.
    let (_driver, operation) = probe_operation(vec![vec![
        Ok(ProbeState::Running),
        Ok(ProbeState::Running),
        Ok(ProbeState::Done),
    ]])
    .await;
    let mut updates = operation.updates();
    assert_eq!(
        updates.next().await.expect("next"),
        Some(ProbeState::Running)
    );
    assert_eq!(updates.next().await.expect("next"), Some(ProbeState::Done));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_final_state_is_followed_by_none_for_ever() {
    let (_driver, operation) = probe_operation(vec![vec![
        Ok(ProbeState::Running),
        Ok(ProbeState::Done),
        Ok(ProbeState::Running),
    ]])
    .await;
    let mut updates = operation.updates();
    assert_eq!(
        updates.next().await.expect("next"),
        Some(ProbeState::Running)
    );
    assert_eq!(updates.next().await.expect("next"), Some(ProbeState::Done));
    // The subscription closed at the final state; the state after it in the script is not a
    // transition this subscriber can be told about, because there are none after a final
    // state.
    assert_eq!(updates.next().await.expect("next"), None);
    assert_eq!(updates.next().await.expect("next"), None);
    assert_eq!(updates.next().await.expect("next"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_subscriptions_see_the_same_sequence_and_neither_steals_from_the_other() {
    let (driver, operation) = probe_operation(vec![
        vec![Ok(ProbeState::Running), Ok(ProbeState::Done)],
        vec![Ok(ProbeState::Running), Ok(ProbeState::Done)],
    ])
    .await;
    let mut screen = operation.updates();
    let mut sync = operation.updates();
    assert_eq!(
        screen.next().await.expect("next"),
        Some(ProbeState::Running)
    );
    assert_eq!(sync.next().await.expect("next"), Some(ProbeState::Running));
    assert_eq!(screen.next().await.expect("next"), Some(ProbeState::Done));
    assert_eq!(sync.next().await.expect("next"), Some(ProbeState::Done));
    assert_eq!(screen.next().await.expect("next"), None);
    assert_eq!(sync.next().await.expect("next"), None);
    assert_eq!(driver.subscriptions(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_ends_short_is_subscribed_to_again() {
    // The client's notifier ends a subscriber's stream when it falls behind, with nothing
    // but a log line to say so, so "the stream ended" never means "the operation finished".
    let (driver, operation) = probe_operation(vec![
        vec![Ok(ProbeState::Running)],
        vec![Ok(ProbeState::Running), Ok(ProbeState::Done)],
    ])
    .await;
    let mut updates = operation.updates();
    assert_eq!(
        updates.next().await.expect("next"),
        Some(ProbeState::Running)
    );
    // The truncation is invisible to the caller: the second subscription's repeat of the
    // current state is dropped and the transition after it is what arrives.
    assert_eq!(updates.next().await.expect("next"), Some(ProbeState::Done));
    assert_eq!(updates.next().await.expect("next"), None);
    assert_eq!(driver.subscriptions(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_ends_short_twice_running_is_an_error() {
    let (driver, operation) =
        probe_operation(vec![vec![Ok(ProbeState::Running)], vec![], vec![]]).await;
    let mut updates = operation.updates();
    assert_eq!(
        updates.next().await.expect("next"),
        Some(ProbeState::Running)
    );
    let err = updates
        .next()
        .await
        .expect_err("a subscription that cannot be re-established must not look finished");
    assert_eq!(err.code, ErrorCode::Internal);
    assert_eq!(driver.subscriptions(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_first_stream_falls_back_to_current_before_giving_up() {
    // A driver's stream is supposed to yield the current state first, but this subscriber has
    // no way to tell "the driver's stream is broken" apart from "the operation was already
    // final and the driver had nothing left to stream" without asking `current` directly.
    // Only the latter should happen in practice, and it must not surface as the `Internal`
    // error `a_stream_that_ends_short_twice_running_is_an_error` covers above.
    let (driver, operation) = probe_operation(vec![vec![]]).await;
    driver.set_current(ProbeState::Done);
    let mut updates = operation.updates();
    assert_eq!(updates.next().await.expect("next"), Some(ProbeState::Done));
    assert_eq!(updates.next().await.expect("next"), None);
    // Settled by the direct read, with no second subscription needed.
    assert_eq!(driver.subscriptions(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_state_reached_while_no_future_was_pending_is_still_delivered() {
    use futures::FutureExt;

    let (driver, sender) = ChannelDriver::new();
    let operation = probe_operation_with(driver as Arc<dyn Driver<ProbeState>>).await;
    let mut updates = operation.updates();
    // Nothing has happened yet, so this cannot resolve; dropping it is exactly what
    // `select!` and a timeout do to the losing branch.
    assert!(updates.next().now_or_never().is_none());
    // The transition happens while no future is pending.
    sender
        .unbounded_send(Ok(ProbeState::Running))
        .expect("the subscription is still open");
    // And it is still the next thing this subscriber is told, with the cursor where it was.
    assert_eq!(
        updates.next().await.expect("next"),
        Some(ProbeState::Running)
    );
    sender
        .unbounded_send(Ok(ProbeState::Done))
        .expect("the subscription is still open");
    assert_eq!(updates.next().await.expect("next"), Some(ProbeState::Done));
    assert_eq!(updates.next().await.expect("next"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_from_the_stream_reaches_the_caller_unchanged() {
    let (_driver, operation) = probe_operation(vec![vec![
        Ok(ProbeState::Running),
        Err(Error::new(ErrorCode::Storage, "the disk went away")),
    ]])
    .await;
    let mut updates = operation.updates();
    assert_eq!(
        updates.next().await.expect("next"),
        Some(ProbeState::Running)
    );
    let err = updates.next().await.expect_err("the storage failure");
    assert_eq!(err.code, ErrorCode::Storage);
}

#[tokio::test(flavor = "multi_thread")]
async fn await_final_reads_until_the_operation_settles() {
    let (_driver, operation) = probe_operation(vec![vec![
        Ok(ProbeState::Running),
        Ok(ProbeState::Running),
        Ok(ProbeState::Done),
    ]])
    .await;
    assert_eq!(
        operation.await_final().await.expect("final"),
        ProbeState::Done
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn await_final_returns_at_once_for_an_operation_that_already_settled() {
    use futures::FutureExt;

    let (_driver, operation) = probe_operation(vec![vec![Ok(ProbeState::Done)]]).await;
    assert_eq!(
        operation
            .await_final()
            .now_or_never()
            .expect("the final state is available at once")
            .expect("final"),
        ProbeState::Done
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_final_state_a_subscriber_hands_out_is_recorded() {
    let (_driver, operation) =
        probe_operation(vec![vec![Ok(ProbeState::Running), Ok(ProbeState::Done)]]).await;
    let mut updates = operation.updates();
    while updates.next().await.expect("next").is_some() {}
    assert_eq!(
        operation.inner.reload().await.expect("record").final_state,
        Some("\"Done\"".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn next_on_a_closed_federation_says_so() {
    let (_driver, live) = probe_operation(vec![vec![Ok(ProbeState::Running)]]).await;
    let closed = FederationInner::detached(live.inner.federation.db(), false);
    let operation = Operation::attach(
        Arc::new(OperationInner {
            federation: closed,
            id: live.inner.id,
            record: live.inner.record.clone(),
        }),
        ScriptedDriver::new(vec![vec![Ok(ProbeState::Running)]]) as Arc<dyn Driver<ProbeState>>,
    );
    // `updates` itself cannot fail, so the closure is reported where a caller can act on it.
    let mut updates = operation.updates();
    assert_eq!(
        updates.next().await.expect_err("closed").code,
        ErrorCode::FederationClosed
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_parked_on_a_stream_is_released_when_the_federation_stops() {
    let (driver, _sender) = ChannelDriver::new();
    let operation = probe_operation_with(driver as Arc<dyn Driver<ProbeState>>).await;
    let mut updates = operation.updates();
    let federation = operation.inner.federation.clone();
    // The `next` below parks on a stream nothing will ever feed. Closing the federation is
    // what has to release it: with only the check at the top of the loop this waits for
    // ever, and the shutdown that is waiting for the subscriber waits with it.
    let (released, ()) = tokio::join!(updates.next(), async {
        tokio::task::yield_now().await;
        federation.set_status(crate::FederationStatus::Closed);
    });
    let err = released.expect_err("the subscriber is released");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

/// A driver that holds the client read guard while parked inside `subscribe`, the way a
/// real driver does across its operation-log read, for the one timing that matters to the
/// federation's close: a `next` dropped while the driver is parked there.
struct GuardHoldingDriver {
    /// Never opened: the driver stays parked for the whole test.
    gate: tokio::sync::Notify,
}

impl Driver<ProbeState> for GuardHoldingDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<ProbeState>> {
        Box::pin(async { Ok(ProbeState::Running) })
    }

    fn subscribe<'a>(
        &'a self,
        federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<ProbeState>>>> {
        Box::pin(async move {
            let _guard = federation.hold_client().await;
            self.gate.notified().await;
            Ok(Box::pin(futures::stream::empty()) as BoxStream<'static, _>)
        })
    }

    fn same_state(&self, previous: &ProbeState, next: &ProbeState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &ProbeState) -> Result<String> {
        Ok(format!("{state:?}"))
    }

    fn decode_state(&self, encoded: &str) -> Result<ProbeState> {
        decode_probe_state(encoded)
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(ErrorCode::Internal, "no details"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_next_whose_driver_held_the_client_guard_does_not_block_the_close() {
    use core::future::Future;
    use core::task::{Context, Poll};

    let driver = Arc::new(GuardHoldingDriver {
        gate: tokio::sync::Notify::new(),
    });
    let operation = probe_operation_with(driver as Arc<dyn Driver<ProbeState>>).await;
    let federation = operation.inner.federation.clone();
    let mut updates = operation.updates();
    // Drive one `next` until the driver is parked holding the guard, then drop it, the way
    // a `select!` that lost its race would, and leave the subscriber idle.
    {
        let mut next = core::pin::pin!(updates.next());
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        for _ in 0..100 {
            assert!(matches!(next.as_mut().poll(&mut cx), Poll::Pending));
            tokio::task::yield_now().await;
        }
    }
    // The close takes the client's write lock before it signals anything, so a guard kept
    // alive by the idle subscriber would hold it off for ever. Keeping the establishment
    // on the subscriber across the drop is exactly what did that.
    let quiesced =
        tokio::time::timeout(core::time::Duration::from_secs(5), federation.quiesce()).await;
    assert!(
        quiesced.is_ok(),
        "the close hung behind an idle subscriber's client guard"
    );
    drop(updates);
}

/// A driver whose stream waits on the client the way the mintv2 facades do: through
/// [`crate::federation::wait_holding_client`], so that the handle it needs is not parked in
/// the stream's own frame.
///
/// `Arc<()>` stands in for the `ClientHandleArc` — a real one needs a federation to open a
/// client against, and the strong count is the whole of what matters here, since
/// `shutdown_client` reclaims the real handle with `Arc::try_unwrap`.
struct ClientWaitingDriver {
    /// The stand-in handle. The test holds one reference; a wait in flight holds the other.
    handle: Arc<()>,
    /// Stands in for the client's task-group shutdown token, which `quiesce` fires.
    stop: tokio::sync::watch::Sender<bool>,
}

impl Driver<ProbeState> for ClientWaitingDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<ProbeState>> {
        Box::pin(async { Ok(ProbeState::Running) })
    }

    fn subscribe<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<ProbeState>>>> {
        let handle = self.handle.clone();
        let mut stop = self.stop.subscribe();
        Box::pin(async move {
            let stream = futures::stream::once(async move {
                crate::federation::wait_holding_client(
                    handle,
                    async move {
                        let _ = stop.wait_for(|stopping| *stopping).await;
                    },
                    // Never ends by itself, like a wait on a federation that has stopped
                    // answering: only the client being told to stop can end it.
                    |held| async move {
                        let _held = held;
                        futures::future::pending::<()>().await;
                        Ok(ProbeState::Done)
                    },
                )
                .await
            });
            Ok(Box::pin(stream) as BoxStream<'static, Result<ProbeState>>)
        })
    }

    fn same_state(&self, previous: &ProbeState, next: &ProbeState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &ProbeState) -> Result<String> {
        Ok(format!("{state:?}"))
    }

    fn decode_state(&self, encoded: &str) -> Result<ProbeState> {
        decode_probe_state(encoded)
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(ErrorCode::Internal, "no details"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_subscriber_parked_on_a_client_wait_still_gives_the_handle_back() {
    use core::future::Future;
    use core::task::{Context, Poll};

    let (stop, _) = tokio::sync::watch::channel(false);
    let handle = Arc::new(());
    let driver = Arc::new(ClientWaitingDriver {
        handle: handle.clone(),
        stop: stop.clone(),
    });
    let operation = probe_operation_with(driver as Arc<dyn Driver<ProbeState>>).await;
    let mut updates = operation.updates();
    // This test and the driver each hold one, and every wait in flight holds one more: the
    // count is back here once the handle has been given back, which is the state
    // `shutdown_client` needs, since it reclaims the real handle with `Arc::try_unwrap`.
    let unheld = Arc::strong_count(&handle);

    // Drive one `next` until the driver's stream is parked on its wait, then drop it and
    // leave the subscriber idle — the subscriber itself stays alive, which is what keeps
    // the stream alive. Nothing polls that stream from here on: a `select!` or a timeout
    // written inside it would never fire again, so a handle parked in its own frame would
    // be beyond reclaiming, and every close from then on would retire the federation and
    // then fail.
    {
        let mut next = core::pin::pin!(updates.next());
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        for _ in 0..100 {
            assert!(matches!(next.as_mut().poll(&mut cx), Poll::Pending));
            tokio::task::yield_now().await;
        }
        assert_eq!(
            Arc::strong_count(&handle),
            unheld + 1,
            "the stream should be waiting on the client by now"
        );
    }

    // What `quiesce` does to the client's task group before `shutdown_client` asks for the
    // last reference.
    stop.send_replace(true);

    // Slept through rather than yielded through: the release happens on a task of its own,
    // and yielding only hands the runtime back to this same future.
    let mut released = false;
    for _ in 0..1_000 {
        if Arc::strong_count(&handle) == unheld {
            released = true;
            break;
        }
        fedimint_core::runtime::sleep(core::time::Duration::from_millis(5)).await;
    }
    assert!(
        released,
        "an idle subscriber held the client handle, so the close could not have it"
    );
    drop(updates);
}

/// A driver shaped like the mintv2 receive subscription: an update that is ready at once,
/// chained to a wait that needs the client.
///
/// The chained future is built when `subscribe` runs but is not polled while the first
/// update is being handed out, so whatever it captured sits in a frame that has never run.
/// It carries a `Weak` and takes its handle when the wait starts, which is what the real
/// one does by looking the federation up again.
struct ChainedClientWaitDriver {
    /// The stand-in handle, as in [`ClientWaitingDriver`]. The driver holds the strong
    /// reference the stream upgrades to.
    handle: Arc<()>,
    /// Stands in for the client's task-group shutdown token, which `quiesce` fires.
    stop: tokio::sync::watch::Sender<bool>,
}

impl Driver<ProbeState> for ChainedClientWaitDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<ProbeState>> {
        Box::pin(async { Ok(ProbeState::Running) })
    }

    fn subscribe<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<ProbeState>>>> {
        let handle = Arc::downgrade(&self.handle);
        let mut stop = self.stop.subscribe();
        Box::pin(async move {
            // Ready immediately, like the `Issuing` an active receive reports.
            let initial = futures::stream::iter(vec![Ok(ProbeState::Running)]);
            let waiting = futures::stream::once(async move {
                let handle = handle
                    .upgrade()
                    .ok_or_else(|| Error::new(ErrorCode::FederationClosed, "the client is gone"))?;
                crate::federation::wait_holding_client(
                    handle,
                    async move {
                        let _ = stop.wait_for(|stopping| *stopping).await;
                    },
                    |held| async move {
                        let _held = held;
                        futures::future::pending::<()>().await;
                        Ok(ProbeState::Done)
                    },
                )
                .await
            });
            Ok(Box::pin(initial.chain(waiting)) as BoxStream<'static, Result<ProbeState>>)
        })
    }

    fn same_state(&self, previous: &ProbeState, next: &ProbeState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &ProbeState) -> Result<String> {
        Ok(format!("{state:?}"))
    }

    fn decode_state(&self, encoded: &str) -> Result<ProbeState> {
        decode_probe_state(encoded)
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(ErrorCode::Internal, "no details"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_that_read_one_update_and_stopped_is_holding_no_client() {
    let (stop, _) = tokio::sync::watch::channel(false);
    let handle = Arc::new(());
    let driver = Arc::new(ChainedClientWaitDriver {
        handle: handle.clone(),
        stop,
    });
    let operation = probe_operation_with(driver as Arc<dyn Driver<ProbeState>>).await;
    let mut updates = operation.updates();
    // This test and the driver each hold one. Anything above this is a client a close
    // cannot have, since `shutdown_client` reclaims the real handle with `Arc::try_unwrap`.
    let unheld = Arc::strong_count(&handle);

    assert_eq!(
        updates.next().await.expect("an update"),
        Some(ProbeState::Running)
    );

    // Not polled again — this is exactly where an application that read the update and
    // went on with its day leaves the subscriber. The rest of the stream has never run,
    // and a handle captured into it at subscribe time would be stranded there for as long
    // as the subscriber lives, failing every close that followed.
    assert_eq!(
        Arc::strong_count(&handle),
        unheld,
        "a subscriber that has only read its first update is holding the client"
    );
    drop(updates);
}

/// A driver whose `current` never resolves and whose `subscribe` either never resolves or
/// hands out an empty stream, for the shutdown timing the other drivers cannot express: a
/// federation that stops while a subscriber is still setting up.
struct PendingDriver {
    /// Whether `subscribe` hangs. When it does not, the empty stream it hands out sends the
    /// engine to `current` instead, which always hangs.
    subscribe_hangs: bool,
}

impl Driver<ProbeState> for PendingDriver {
    fn current<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<ProbeState>> {
        Box::pin(futures::future::pending())
    }

    fn subscribe<'a>(
        &'a self,
        _federation: &'a FederationInner,
        _id: UpstreamOperationId,
        _record: &'a OperationRecord,
    ) -> BoxFuture<'a, Result<BoxStream<'static, Result<ProbeState>>>> {
        if self.subscribe_hangs {
            return Box::pin(futures::future::pending());
        }
        Box::pin(async { Ok(Box::pin(futures::stream::empty()) as BoxStream<'static, _>) })
    }

    fn same_state(&self, previous: &ProbeState, next: &ProbeState) -> bool {
        previous == next
    }

    fn encode_state(&self, state: &ProbeState) -> Result<String> {
        Ok(format!("{state:?}"))
    }

    fn decode_state(&self, encoded: &str) -> Result<ProbeState> {
        decode_probe_state(encoded)
    }

    fn decode_details(&self, _json: &str) -> Result<Box<dyn Any + Send + Sync>> {
        Err(Error::new(
            ErrorCode::Internal,
            "the pending probe has no details",
        ))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_parked_in_subscribe_is_released_when_the_federation_stops() {
    let driver = Arc::new(PendingDriver {
        subscribe_hangs: true,
    });
    let operation = probe_operation_with(driver as Arc<dyn Driver<ProbeState>>).await;
    let mut updates = operation.updates();
    let federation = operation.inner.federation.clone();
    // The `next` below parks inside the driver's `subscribe`, before any stream exists to
    // race. Closing the federation has to release it from there too.
    let (released, ()) = tokio::join!(updates.next(), async {
        tokio::task::yield_now().await;
        federation.set_status(crate::FederationStatus::Closed);
    });
    let err = released.expect_err("the subscriber is released");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subscriber_parked_in_the_direct_read_is_released_when_the_federation_stops() {
    let driver = Arc::new(PendingDriver {
        subscribe_hangs: false,
    });
    let operation = probe_operation_with(driver as Arc<dyn Driver<ProbeState>>).await;
    let mut updates = operation.updates();
    let federation = operation.inner.federation.clone();
    // The first stream is empty, so the `next` below parks inside the driver's `current`,
    // the direct-read fallback that settles whether the operation had already finished.
    let (released, ()) = tokio::join!(updates.next(), async {
        tokio::task::yield_now().await;
        federation.set_status(crate::FederationStatus::Closed);
    });
    let err = released.expect_err("the subscriber is released");
    assert_eq!(err.code, ErrorCode::FederationClosed);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_final_state_left_in_handoff_is_retried_and_persisted() {
    // Stands in for a `next()` future dropped after it committed to handing out a final
    // state but before the persist that follows completed: `self.handoff` is exactly what
    // that in-flight future would have left behind, planted directly here because neither
    // the scripted nor the channel driver can pause a real subscriber mid-persist. Nothing
    // reads the stream in this test at all, which is the point: the handoff alone must be
    // enough to finish the job.
    let (_driver, operation) = probe_operation(vec![vec![]]).await;
    let mut updates = operation.updates();
    updates.handoff = Some(ProbeState::Done);
    assert_eq!(
        operation.inner.reload().await.expect("record").final_state,
        None
    );
    assert_eq!(updates.next().await.expect("next"), Some(ProbeState::Done));
    // Persisted by the retry, not lost with the future that first reached it.
    assert_eq!(
        operation.inner.reload().await.expect("record").final_state,
        Some("\"Done\"".to_owned())
    );
    // And the subscription is closed for good, exactly as if the persist had gone through
    // on the first attempt.
    assert_eq!(updates.next().await.expect("next"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancellation_intent_is_written_once_and_survives_a_second_request() {
    let (_driver, operation) = probe_operation(vec![]).await;
    assert_eq!(
        operation
            .inner
            .reload()
            .await
            .expect("record")
            .cancel_requested_at,
        None
    );

    operation
        .inner
        .persist_cancel_request()
        .await
        .expect("request");
    let first = operation
        .inner
        .reload()
        .await
        .expect("record")
        .cancel_requested_at
        .expect("the intent was recorded");

    operation
        .inner
        .persist_cancel_request()
        .await
        .expect("second request");
    assert_eq!(
        operation
            .inner
            .reload()
            .await
            .expect("record")
            .cancel_requested_at,
        Some(first),
        "a second request is not a second intent"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancellation_asked_for_after_the_end_changes_nothing() {
    let (driver, operation) = probe_operation(vec![]).await;
    driver.set_current(ProbeState::Done);
    operation
        .state()
        .await
        .expect("state records the final state");

    operation
        .inner
        .persist_cancel_request()
        .await
        .expect("request");
    assert_eq!(
        operation
            .inner
            .reload()
            .await
            .expect("record")
            .cancel_requested_at,
        None,
        "there is nothing left to cancel once the outcome is recorded"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phase_only_ever_moves_forward() {
    let (_driver, operation) = probe_operation(vec![]).await;
    assert_eq!(operation.inner.reload().await.expect("record").phase, None);

    operation.inner.record_phase(2).await.expect("phase");
    assert_eq!(
        operation.inner.reload().await.expect("record").phase,
        Some(2)
    );

    // A stream that replays an earlier transition must not walk the phase back: after a
    // restart the phase is the only thing that tells two identically named upstream events
    // apart.
    operation.inner.record_phase(1).await.expect("phase");
    assert_eq!(
        operation.inner.reload().await.expect("record").phase,
        Some(2)
    );

    operation.inner.record_phase(3).await.expect("phase");
    assert_eq!(
        operation.inner.reload().await.expect("record").phase,
        Some(3)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn details_can_be_rewritten_once_a_later_fact_is_known() {
    let db = crate::db::federation_namespace(&crate::db::in_memory_root(), [1u8; 32]);
    let federation = FederationInner::detached(db.clone(), true);
    let id = UpstreamOperationId([9u8; 32]);
    let operation = federation
        .create_operation(
            id,
            kinds::ECASH_SEND,
            "mint",
            &serde_json::json!({"settled_at": null}),
            Arc::new(ProbeEcashSendDriver) as Arc<dyn Driver<EcashSendState>>,
        )
        .await
        .expect("create");

    write_details_in(&db, id, r#"{"settled_at":7}"#.to_owned())
        .await
        .expect("rewrite");
    assert_eq!(
        operation.inner().reload().await.expect("reload").details,
        r#"{"settled_at":7}"#
    );

    // A record that has gone is not a failure to write.
    write_details_in(&db, UpstreamOperationId([10u8; 32]), "{}".to_owned())
        .await
        .expect("no record is fine");
}
