use std::io;
use std::panic::Location;
use std::sync::{Arc, Mutex};

use tracing::{Level, Metadata};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;

use super::{
    DEFAULT_DIRECTIVES, Filter, LogType, is_public, layer, panic_header, write,
    write_with_private_tail,
};

#[test]
fn levels_map_one_tier_up_so_info_persists() {
    assert_eq!(LogType::from_level(&Level::ERROR), LogType::Fault);
    assert_eq!(LogType::from_level(&Level::WARN), LogType::Error);
    // The one that matters: `OS_LOG_TYPE_INFO` is memory-only.
    assert_eq!(LogType::from_level(&Level::INFO), LogType::Default);
    assert_eq!(LogType::from_level(&Level::DEBUG), LogType::Debug);
    assert_eq!(LogType::from_level(&Level::TRACE), LogType::Debug);
}

#[test]
fn only_info_and_above_is_public() {
    assert!(is_public(&Level::ERROR));
    assert!(is_public(&Level::WARN));
    assert!(is_public(&Level::INFO));
    assert!(!is_public(&Level::DEBUG));
    assert!(!is_public(&Level::TRACE));
}

#[test]
fn an_unset_filter_is_the_default() {
    let filter = Filter::from_configured(None);
    assert_eq!(filter.effective, DEFAULT_DIRECTIVES);
    assert!(filter.rejected.is_none());
}

#[test]
fn a_valid_filter_is_used_as_given() {
    let filter = Filter::from_configured(Some("debug,iroh=warn".to_owned()));
    assert_eq!(filter.effective, "debug,iroh=warn");
    assert!(filter.rejected.is_none());
}

#[test]
fn an_unparseable_filter_falls_back_and_is_reported() {
    let filter = Filter::from_configured(Some("fedimint=loud".to_owned()));
    assert_eq!(filter.effective, DEFAULT_DIRECTIVES);
    let (directives, _err) = filter.rejected.expect("the bad value is reported");
    assert_eq!(directives, "fedimint=loud");
}

#[test]
fn writing_through_the_shim_does_not_crash() {
    // Exercises the real FFI path on the host: an entry over the size
    // limit, an interior NUL, and a `%` that must not be read as a format.
    let long = "é".repeat(1_500);
    write(LogType::Default, true, &long);
    write(
        LogType::Debug,
        false,
        "contains a \0 NUL and a %s %n format",
    );
}

#[test]
fn a_panic_header_carries_no_payload() {
    let location = Location::caller();
    let header = panic_header("worker-1", Some(location));
    assert_eq!(
        header,
        format!(
            "panic on thread 'worker-1' at {}:{}:{}: ",
            location.file(),
            location.line(),
            location.column()
        )
    );
    assert_eq!(
        panic_header("<unnamed>", None),
        "panic on thread '<unnamed>': "
    );
}

#[test]
fn writing_a_panic_through_the_shim_does_not_crash() {
    let header = panic_header("worker-1", Some(Location::caller()));
    write_with_private_tail(LogType::Fault, &header, &"é".repeat(1_500));
    write_with_private_tail(LogType::Fault, &header, "a \0 NUL and %s %n");
    write_with_private_tail(LogType::Fault, &header, "");
}

#[test]
fn writing_a_panic_with_long_header_does_not_crash() {
    // A header longer than MAX_ENTRY_BYTES - MIN_PRIVATE_CHUNK_BYTES (744 bytes)
    // routes public and private as separate entries so neither exceeds the entry limit.
    let long_header = "h".repeat(800);
    write_with_private_tail(LogType::Fault, &long_header, &"é".repeat(1_500));
    write_with_private_tail(LogType::Fault, &long_header, "");
}

/// Records each formatted event with the privacy the real writer would
/// give it, instead of sending it to os_log.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<(bool, String)>>>);

struct CaptureWriter {
    public: bool,
    buffer: Vec<u8>,
    sink: Arc<Mutex<Vec<(bool, String)>>>,
}

impl io::Write for CaptureWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for CaptureWriter {
    fn drop(&mut self) {
        let text = String::from_utf8_lossy(&self.buffer).into_owned();
        self.sink
            .lock()
            .expect("not poisoned")
            .push((self.public, text));
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = CaptureWriter;

    fn make_writer(&'a self) -> Self::Writer {
        unreachable!("the fmt layer always asks with the event's metadata")
    }

    fn make_writer_for(&'a self, meta: &Metadata<'_>) -> Self::Writer {
        CaptureWriter {
            public: is_public(meta.level()),
            buffer: Vec::new(),
            sink: self.0.clone(),
        }
    }
}

#[test]
fn a_debug_span_around_a_warning_stays_out_of_the_public_record() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("debug"))
        .with(layer(capture.clone()));

    tracing::subscriber::with_default(subscriber, || {
        let _pay = tracing::debug_span!("pay", preimage = "dummy-preimage").entered();
        tracing::warn!("payment failed");
        tracing::debug!("payment detail");
        let _op = tracing::info_span!("op", operation_id = "op-1").entered();
        tracing::warn!("still failing");
    });

    let records = capture.0.lock().expect("not poisoned").clone();
    assert_eq!(records.len(), 3, "{records:?}");

    let (public, private): (Vec<_>, Vec<_>) = records.into_iter().partition(|(public, _)| *public);
    assert_eq!(public.len(), 2, "{public:?}");
    for (_, text) in &public {
        assert!(!text.contains("dummy-preimage"), "leaked: {text}");
        assert!(
            !text.contains("pay{") && !text.contains("pay:"),
            "named a private span: {text}"
        );
    }
    assert!(public[0].1.contains("payment failed"), "{public:?}");
    // Context from a public span still comes through.
    assert!(
        public[1].1.contains("op{operation_id=\"op-1\"}"),
        "{public:?}"
    );
    assert!(public[1].1.contains("still failing"), "{public:?}");

    // Where the record is private anyway, nothing is held back.
    let [(_, detail)] = private.as_slice() else {
        panic!("one private record expected: {private:?}");
    };
    assert!(
        detail.contains("pay{preimage=\"dummy-preimage\"}"),
        "{detail}"
    );
    assert!(detail.contains("payment detail"), "{detail}");
}
