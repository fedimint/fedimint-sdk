//! LNURL-pay (LUD-06): asking a Lightning Address's or an `lnurl`'s service for its terms, and
//! for an invoice to quote.
//!
//! `fedimint-lnurl` parses the identifiers and supplies the response shapes. The requests are
//! made here rather than with its `request` and `get_invoice`, which have no timeout, report
//! every failure as a string, and read the whole pay response before its `tag` could say the
//! identifier names some other kind of LNURL service.

use core::time::Duration;

use fedimint_core::bitcoin::hashes::{Hash, sha256};
use fedimint_core::util::SafeUrl;
use fedimint_ln_common::lightning_invoice::Bolt11InvoiceDescriptionRef;
use fedimint_lnurl::{InvoiceResponse, PayResponse};
use serde_json::Value;

use crate::{Amount, Bolt11Invoice, Error, ErrorCode, Result};

/// How long one request to an LNURL-pay service may take, from sending it to the last byte of
/// the answer, before the call fails with [`ErrorCode::Timeout`].
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The terms an LNURL-pay service offers: what it accepts and what it says the payment is for.
///
/// Produced by [`Lightning::resolve_lnurl`](crate::Lightning::resolve_lnurl). Show
/// [`description`](LnurlPay::description) and let the user pick an amount between
/// [`min_sendable`](LnurlPay::min_sendable) and [`max_sendable`](LnurlPay::max_sendable), then
/// pass both to [`Lightning::quote_lnurl`](crate::Lightning::quote_lnurl).
///
/// It also holds what the quote needs and a caller has no reason to read: where to ask for the
/// invoice, and the exact metadata the invoice has to commit to.
#[derive(Debug, Clone)]
// An object rather than a record: a record crosses by value with every field public, and the
// callback and metadata it carries are what the invoice is fetched from and checked against.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct LnurlPay {
    /// Where to ask for an invoice (LUD-06 `callback`).
    callback: SafeUrl,
    /// The service's metadata exactly as sent, whose SHA-256 the invoice's description hash
    /// must be.
    metadata: String,
    min_sendable: Amount,
    max_sendable: Amount,
    description: String,
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl LnurlPay {
    /// The smallest amount the service accepts.
    pub fn min_sendable(&self) -> Amount {
        self.min_sendable
    }

    /// The largest amount the service accepts. Equal to
    /// [`min_sendable`](LnurlPay::min_sendable) for a service that asks for one fixed amount.
    pub fn max_sendable(&self) -> Amount {
        self.max_sendable
    }

    /// What the service says the payment is for: the `text/plain` entry of its metadata.
    ///
    /// The payee's own text. Control characters are replaced with U+FFFD, as
    /// [`Bolt11Invoice::description`] does, but show it as the payee's words, not the app's.
    pub fn description(&self) -> String {
        self.description.clone()
    }
}

/// Asks the LNURL-pay service at `url` for its terms (LUD-06, first request).
pub(super) async fn resolve(url: &SafeUrl) -> Result<LnurlPay> {
    let body = get_json(url, None).await?;
    match body.get("tag").and_then(Value::as_str) {
        Some("payRequest") => {}
        Some(tag) => {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                format!("this lnurl names a {tag} service, not a payRequest one"),
            ));
        }
        None => return Err(service("the pay response has no tag")),
    }
    let pay: PayResponse = serde_json::from_value(body)
        .map_err(|err| service(format!("the pay response is malformed: {err}")))?;
    let callback = SafeUrl::parse(&pay.callback)
        .map_err(|err| service(format!("the callback is not a valid URL: {err}")))?;
    if pay.min_sendable > pay.max_sendable {
        return Err(service(format!(
            "minSendable {} exceeds maxSendable {}",
            pay.min_sendable, pay.max_sendable
        )));
    }
    let description = plain_text_description(&pay.metadata)?;
    Ok(LnurlPay {
        callback,
        metadata: pay.metadata,
        min_sendable: Amount::from_msats(pay.min_sendable),
        max_sendable: Amount::from_msats(pay.max_sendable),
        description,
    })
}

/// Asks the service for an invoice of `amount` (LUD-06, second request), and holds it to the
/// two promises LUD-06 has the wallet verify: that it is for exactly `amount`, and that its
/// description hash is the SHA-256 of the metadata the terms came with.
pub(super) async fn invoice(pay: &LnurlPay, amount: Amount) -> Result<Bolt11Invoice> {
    if amount < pay.min_sendable || amount > pay.max_sendable || amount == Amount::from_msats(0) {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            format!(
                "{} msat is outside the {} to {} msat this service accepts",
                amount.msats(),
                pay.min_sendable.msats(),
                pay.max_sendable.msats()
            ),
        ));
    }
    let body = get_json(&pay.callback, Some(amount)).await?;
    let response: InvoiceResponse = serde_json::from_value(body)
        .map_err(|err| service(format!("the invoice response is malformed: {err}")))?;
    let invoice = response.pr;
    if invoice.amount_milli_satoshis() != Some(amount.msats()) {
        return Err(service(format!(
            "asked for an invoice of {} msat and got one of {}",
            amount.msats(),
            invoice
                .amount_milli_satoshis()
                .map_or_else(|| "no amount".to_owned(), |msats| format!("{msats} msat"))
        )));
    }
    let committed = match invoice.description() {
        Bolt11InvoiceDescriptionRef::Hash(hash) => {
            hash.0 == sha256::Hash::hash(pay.metadata.as_bytes())
        }
        Bolt11InvoiceDescriptionRef::Direct(_) => false,
    };
    if !committed {
        return Err(service(
            "the invoice's description hash is not the SHA-256 of the service's metadata",
        ));
    }
    Ok(Bolt11Invoice::from_upstream(invoice))
}

/// GETs `url`, with `amount` as the LUD-06 `amount` query parameter when there is one, and
/// returns the JSON body of a successful answer.
///
/// An LNURL error (`{"status": "ERROR", "reason": …}`) is a failure whatever the HTTP status it
/// came with: services send it with 200 and with 4xx alike.
async fn get_json(url: &SafeUrl, amount: Option<Amount>) -> Result<Value> {
    let client = reqwest::Client::builder()
        .build()
        .map_err(|err| Error::new(ErrorCode::Internal, format!("no HTTP client: {err}")))?;
    let mut request = client.get(url.as_str()).timeout(REQUEST_TIMEOUT);
    if let Some(amount) = amount {
        // Appended to whatever query the callback already has.
        request = request.query(&[("amount", amount.msats())]);
    }
    let response = request.send().await.map_err(http_failure)?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(http_failure)?;
    let body = serde_json::from_slice::<Value>(&bytes).ok();
    if let Some(reason) = body.as_ref().and_then(lnurl_error) {
        return Err(service(format!("the service refused: {reason}")));
    }
    if !status.is_success() {
        return Err(service(format!("the service answered HTTP {status}")));
    }
    body.ok_or_else(|| service("the service did not answer with JSON"))
}

/// The reason of an LNURL error response, if `body` is one.
fn lnurl_error(body: &Value) -> Option<String> {
    if body.get("status").and_then(Value::as_str)? != "ERROR" {
        return None;
    }
    Some(
        body.get("reason")
            .and_then(Value::as_str)
            .unwrap_or("no reason given")
            .to_owned(),
    )
}

/// The `text/plain` entry of LUD-06 metadata: a JSON array of `[mime type, content]` pairs, in
/// which that entry is mandatory.
fn plain_text_description(metadata: &str) -> Result<String> {
    let entries: Vec<Value> = serde_json::from_str(metadata)
        .map_err(|err| service(format!("the metadata is not a JSON array: {err}")))?;
    let text = entries
        .iter()
        .find_map(|entry| match entry.as_array()?.as_slice() {
            [Value::String(mime), Value::String(text), ..] if mime == "text/plain" => Some(text),
            _ => None,
        })
        .ok_or_else(|| service("the metadata has no text/plain entry"))?;
    // The same replacement `Bolt11Invoice::description` gets from lightning-invoice's
    // `Description` display: this text is the payee's and ends up in a UI.
    Ok(text
        .chars()
        .map(|c| {
            if c.is_control() {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        })
        .collect())
}

fn http_failure(err: reqwest::Error) -> Error {
    if err.is_timeout() {
        return Error::new(
            ErrorCode::Timeout,
            format!("the LNURL service did not answer within {REQUEST_TIMEOUT:?}"),
        );
    }
    service(format!("could not reach the service: {err}"))
}

fn service(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::LnurlService, message)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::sync::{Arc, Mutex};

    use fedimint_core::secp256k1::{Secp256k1, SecretKey};
    use fedimint_ln_common::lightning_invoice::{Currency, InvoiceBuilder, PaymentSecret};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    /// LUD-06 metadata as a service sends it: the `text/plain` entry is not the first, it
    /// carries a control character, and the whitespace is not what a JSON serializer would
    /// write, so hashing anything but these exact bytes gives another hash.
    const METADATA: &str = r#"[["image/png;base64", "iVBORw0KGgo="], ["text/plain", "Tips for alice\u0007"], ["text/identifier", "alice@example.com"]]"#;
    const MIN_MSATS: u64 = 1_000;
    const MAX_MSATS: u64 = 5_000_000;

    /// A local HTTP/1.1 server that answers every request with `answer(base, target)` and
    /// records each request target (path and query).
    struct MockService {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl MockService {
        async fn start(
            answer: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
        ) -> MockService {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let base = format!("http://{}", listener.local_addr().expect("address"));
            let requests = Arc::new(Mutex::new(Vec::new()));
            let (served_base, seen) = (base.clone(), requests.clone());
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let mut head = Vec::new();
                    let mut chunk = [0u8; 1024];
                    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(read) => head.extend_from_slice(&chunk[..read]),
                        }
                    }
                    let head = String::from_utf8_lossy(&head);
                    let target = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                    seen.lock().expect("lock").push(target.clone());
                    let (status, body) = answer(&served_base, &target);
                    let response = format!(
                        "HTTP/1.1 {status} Mock\r\ncontent-type: application/json\r\n\
                         content-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });
            MockService { base, requests }
        }

        /// A pay service whose callback is `/cb?user=alice` and answers with `issue(amount)`.
        async fn pay(issue: impl Fn(u64) -> (u16, String) + Send + Sync + 'static) -> MockService {
            MockService::start(move |base, target| match target.strip_prefix("/cb?") {
                Some(query) => {
                    let amount = query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("amount="))
                        .and_then(|msats| msats.parse().ok())
                        .expect("the callback is asked for an amount");
                    issue(amount)
                }
                None => ok(pay_response(base)),
            })
            .await
        }

        fn url(&self) -> SafeUrl {
            SafeUrl::parse(&format!("{}/.well-known/lnurlp/alice", self.base)).expect("url")
        }

        fn requests(&self) -> Vec<String> {
            self.requests.lock().expect("lock").clone()
        }
    }

    fn ok(body: Value) -> (u16, String) {
        (200, body.to_string())
    }

    fn pay_response(base: &str) -> Value {
        json!({
            "tag": "payRequest",
            "callback": format!("{base}/cb?user=alice"),
            "metadata": METADATA,
            "minSendable": MIN_MSATS,
            "maxSendable": MAX_MSATS,
        })
    }

    /// A signed regtest invoice for `msats`, committing to `description_hash`.
    fn invoice_with(msats: Option<u64>, description: Description) -> String {
        let secp = Secp256k1::new();
        let key = SecretKey::from_slice(&[0x11; 32]).expect("key");
        let builder = InvoiceBuilder::new(Currency::Regtest)
            .payment_hash(sha256::Hash::hash(&[0x22; 32]))
            .payment_secret(PaymentSecret([0x33; 32]))
            .duration_since_epoch(Duration::from_secs(1_700_000_000))
            .min_final_cltv_expiry_delta(144);
        let builder = match description {
            Description::HashOf(text) => {
                builder.description_hash(sha256::Hash::hash(text.as_bytes()))
            }
            Description::Text(text) => builder.description(text.to_owned()),
        };
        let builder = match msats {
            Some(msats) => builder.amount_milli_satoshis(msats),
            None => builder,
        };
        builder
            .build_signed(|hash| secp.sign_ecdsa_recoverable(hash, &key))
            .expect("invoice")
            .to_string()
    }

    enum Description {
        HashOf(&'static str),
        Text(&'static str),
    }

    fn invoice_response(invoice: String) -> (u16, String) {
        ok(json!({ "pr": invoice, "routes": [] }))
    }

    /// The service as LUD-06 has it behave: an invoice for the amount asked, committing to the
    /// metadata.
    fn honest(amount: u64) -> (u16, String) {
        invoice_response(invoice_with(Some(amount), Description::HashOf(METADATA)))
    }

    #[tokio::test]
    async fn resolve_reads_the_bounds_and_the_plain_text_description() {
        let service = MockService::pay(honest).await;
        let pay = resolve(&service.url()).await.expect("resolves");

        assert_eq!(pay.min_sendable(), Amount::from_msats(MIN_MSATS));
        assert_eq!(pay.max_sendable(), Amount::from_msats(MAX_MSATS));
        assert_eq!(pay.description(), "Tips for alice\u{FFFD}");
        assert_eq!(service.requests(), ["/.well-known/lnurlp/alice"]);
    }

    #[tokio::test]
    async fn an_amount_is_held_to_the_bounds_before_the_service_is_asked() {
        let service = MockService::pay(honest).await;
        let pay = resolve(&service.url()).await.expect("resolves");

        for outside in [MIN_MSATS - 1, MAX_MSATS + 1] {
            let error = invoice(&pay, Amount::from_msats(outside))
                .await
                .expect_err("outside the bounds");
            assert_eq!(error.code, ErrorCode::InvalidInput, "{outside} msat");
        }
        assert_eq!(service.requests().len(), 1, "no invoice was asked for");

        for edge in [MIN_MSATS, MAX_MSATS] {
            let invoice = invoice(&pay, Amount::from_msats(edge))
                .await
                .expect("the bounds are inclusive");
            assert_eq!(invoice.amount(), Some(Amount::from_msats(edge)));
        }
        assert_eq!(
            service.requests()[1..],
            [
                format!("/cb?user=alice&amount={MIN_MSATS}"),
                format!("/cb?user=alice&amount={MAX_MSATS}"),
            ]
        );
    }

    #[tokio::test]
    async fn a_zero_amount_is_refused_even_when_the_service_allows_it() {
        let service = MockService::pay(honest).await;
        let mut pay = resolve(&service.url()).await.expect("resolves");
        pay.min_sendable = Amount::from_msats(0);

        let error = invoice(&pay, Amount::from_msats(0))
            .await
            .expect_err("zero");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(service.requests().len(), 1);
    }

    #[tokio::test]
    async fn an_invoice_that_does_not_commit_to_the_metadata_is_refused() {
        // The invoice commits to the hash of something other than the raw metadata: the
        // description alone, other metadata, or no hash at all.
        for (case, description) in [
            (
                "hash of the text/plain entry",
                Description::HashOf("Tips for alice\u{7}"),
            ),
            (
                "hash of other metadata",
                Description::HashOf(r#"[["text/plain","Tips for alice\u0007"]]"#),
            ),
            ("direct description", Description::Text("Tips for alice")),
        ] {
            let description = Arc::new(Mutex::new(Some(description)));
            let service = MockService::pay(move |amount| {
                let description = description.lock().expect("lock").take().expect("once");
                invoice_response(invoice_with(Some(amount), description))
            })
            .await;
            let pay = resolve(&service.url()).await.expect("resolves");

            let error = invoice(&pay, Amount::from_msats(MIN_MSATS))
                .await
                .expect_err(case);
            assert_eq!(error.code, ErrorCode::LnurlService, "{case}");
        }
    }

    #[tokio::test]
    async fn an_invoice_for_another_amount_is_refused() {
        for (case, issued) in [
            ("one msat more", Some(MIN_MSATS + 1)),
            ("one msat less", Some(MIN_MSATS - 1)),
            ("no amount", None),
        ] {
            let service = MockService::pay(move |_| {
                invoice_response(invoice_with(issued, Description::HashOf(METADATA)))
            })
            .await;
            let pay = resolve(&service.url()).await.expect("resolves");

            let error = invoice(&pay, Amount::from_msats(MIN_MSATS))
                .await
                .expect_err(case);
            assert_eq!(error.code, ErrorCode::LnurlService, "{case}");
        }
    }

    #[tokio::test]
    async fn an_lnurl_of_another_kind_is_invalid_input() {
        let service = MockService::start(|base, _| {
            ok(json!({
                "tag": "withdrawRequest",
                "callback": format!("{base}/withdraw"),
                "k1": "00".repeat(32),
                "defaultDescription": "a withdrawal",
                "minWithdrawable": MIN_MSATS,
                "maxWithdrawable": MAX_MSATS,
            }))
        })
        .await;

        let error = resolve(&service.url())
            .await
            .expect_err("not a pay service");
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }

    #[tokio::test]
    async fn a_pay_response_that_breaks_lud06_is_a_service_failure() {
        let without_tag = |base: &str| {
            let mut response = pay_response(base);
            response.as_object_mut().expect("object").remove("tag");
            response
        };
        let inverted_bounds = |base: &str| {
            let mut response = pay_response(base);
            response["minSendable"] = json!(MAX_MSATS + 1);
            response
        };
        let no_plain_text = |base: &str| {
            let mut response = pay_response(base);
            response["metadata"] = json!(r#"[["text/identifier", "alice@example.com"]]"#);
            response
        };
        let metadata_not_json = |base: &str| {
            let mut response = pay_response(base);
            response["metadata"] = json!("Tips for alice");
            response
        };
        type Response = fn(&str) -> Value;
        let cases: [(&str, Response); 4] = [
            ("no tag", without_tag),
            ("min above max", inverted_bounds),
            ("no text/plain", no_plain_text),
            ("metadata not JSON", metadata_not_json),
        ];
        for (case, response) in cases {
            let service = MockService::start(move |base, _| ok(response(base))).await;
            let error = resolve(&service.url()).await.expect_err(case);
            assert_eq!(error.code, ErrorCode::LnurlService, "{case}");
        }
    }

    #[tokio::test]
    async fn an_lnurl_error_is_a_service_failure_whatever_the_http_status() {
        for status in [200, 404] {
            let service = MockService::start(move |_, _| {
                (
                    status,
                    json!({ "status": "ERROR", "reason": "no such user" }).to_string(),
                )
            })
            .await;
            let error = resolve(&service.url()).await.expect_err("refused");
            assert_eq!(error.code, ErrorCode::LnurlService, "HTTP {status}");
            assert!(error.message.contains("no such user"), "{}", error.message);
        }

        let service =
            MockService::pay(|_| ok(json!({ "status": "ERROR", "reason": "amount too high" })))
                .await;
        let pay = resolve(&service.url()).await.expect("resolves");
        let error = invoice(&pay, Amount::from_msats(MIN_MSATS))
            .await
            .expect_err("refused");
        assert_eq!(error.code, ErrorCode::LnurlService);

        let service = MockService::start(|_, _| (502, "<html>bad gateway</html>".to_owned())).await;
        let error = resolve(&service.url()).await.expect_err("not JSON");
        assert_eq!(error.code, ErrorCode::LnurlService);
    }

    #[tokio::test]
    async fn an_unreachable_service_is_a_service_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        drop(listener);

        let url =
            SafeUrl::parse(&format!("http://{address}/.well-known/lnurlp/alice")).expect("url");
        let error = resolve(&url).await.expect_err("nothing listens");
        assert_eq!(error.code, ErrorCode::LnurlService);
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_never_answers_times_out() {
        // Accepts the connection, then holds it without a word.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });

        let url =
            SafeUrl::parse(&format!("http://{address}/.well-known/lnurlp/alice")).expect("url");
        let error = resolve(&url).await.expect_err("never answers");
        assert_eq!(error.code, ErrorCode::Timeout);
    }
}
