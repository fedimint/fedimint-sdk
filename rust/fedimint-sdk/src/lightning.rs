//! Bolt11 lightning: paying invoices and getting paid.

use std::sync::Arc;

use fedimint_client::Client;
use fedimint_client_module::ClientModuleInstance;
use fedimint_client_module::TransactionSubmitError;
use fedimint_client_module::transaction::FeeQuote;
use fedimint_core::config;
use fedimint_core::util::{FmtCompact, SafeUrl};
use fedimint_lnv2_common::gateway_api::PaymentFee;

use crate::{
    Amount, Bolt11Invoice, Error, ErrorCode, ErrorDetails, GatewayId, Network, Operation,
    OperationState, Preimage, Result, Timestamp,
};

mod driver;
#[cfg(feature = "v1-modules")]
mod v1;
mod v2;
mod wire;

pub(crate) use driver::{LnBackfiller, LnReceiveDriver, LnSendDriver};

/// The lightning facade for one federation.
///
/// Obtained from [`Federation::lightning`](crate::Federation::lightning),
/// which returns `None` when the federation has no lightning module.
///
/// Gateway selection, gateway verification and fee quoting happen inside the
/// facade, before an invoice is created or a payment is funded. A gateway
/// problem is therefore an error from the call that started the operation,
/// not a failure halfway through it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct Lightning {
    inner: Arc<LightningInner>,
}

// `quote` is exported under its own name, unchanged: `LnQuote` is a UniFFI
// object (see below), and a bare object returned through `Result<T>`
// crosses the boundary with no adapter needed. `send` and `receive` still
// need one, in `ffi/lightning.rs`: `send`'s real parameter is an owned
// `LnQuote`, which an object can never cross as (only `Arc<LnQuote>` can),
// and `receive`'s real return type names the generic
// `Operation<LnReceiveState>`, which cannot cross at all.
#[cfg_attr(
    all(feature = "uniffi", not(target_family = "wasm")),
    uniffi::export(async_runtime = "tokio")
)]
#[cfg_attr(all(feature = "uniffi", target_family = "wasm"), uniffi::export)]
impl Lightning {
    /// Plans a payment and returns an executable quote for it.
    ///
    /// The returned [`LnQuote`] is the frozen plan for paying `invoice`: the
    /// amount the invoice names, the route, the aggregate fee and the total
    /// debit. Show those numbers to the user, then pass the quote to
    /// [`Lightning::send`], whose docs say exactly what executing it
    /// guarantees.
    ///
    /// The amount is always the invoice's own. An invoice that names no
    /// amount cannot be paid through fedimint and is refused here with
    /// [`AmountlessInvoice`](crate::ErrorCode::AmountlessInvoice); check
    /// [`Bolt11Invoice::amount`](crate::Bolt11Invoice::amount) first to show
    /// the user a better message than a failed quote.
    ///
    /// The invoice's network is checked here against
    /// [`Federation::network`](crate::Federation::network). The comparison is
    /// by BOLT11 currency class, which is all an invoice can express: a `tb`
    /// invoice is compatible with a federation on testnet3 or testnet4 alike.
    /// A mismatch fails with
    /// [`NetworkMismatch`](crate::ErrorCode::NetworkMismatch), whose
    /// [`ErrorDetails::NetworkMismatch`](crate::ErrorDetails::NetworkMismatch)
    /// names the federation's network, every network the invoice could have
    /// been for and the currency prefix that was seen.
    ///
    /// Quotes expire; see [`LnQuote::expires_at`].
    ///
    /// # Errors
    ///
    /// [`AmountlessInvoice`](crate::ErrorCode::AmountlessInvoice) for an
    /// invoice that names no amount,
    /// [`NetworkMismatch`](crate::ErrorCode::NetworkMismatch) for an invoice
    /// denominated for another network,
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for an invoice that
    /// has already expired,
    /// [`GatewayUnavailable`](crate::ErrorCode::GatewayUnavailable) when no
    /// gateway can be selected and verified,
    /// [`InsufficientBalance`](crate::ErrorCode::InsufficientBalance) when
    /// the balance cannot cover [`LnQuote::total`],
    /// [`Recovering`](crate::ErrorCode::Recovering) while the federation's
    /// recovery is incomplete,
    /// [`NotSupported`](crate::ErrorCode::NotSupported),
    /// [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable),
    /// [`Timeout`](crate::ErrorCode::Timeout),
    /// [`Internal`](crate::ErrorCode::Internal) for a failure this crate
    /// does not expect, which indicates a bug, and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn quote(&self, invoice: &Bolt11Invoice) -> Result<LnQuote> {
        let federation = &self.inner.federation;
        // The three generation-independent refusals run before the client is touched, so an
        // amountless or foreign-network invoice fails the same way on both generations and on
        // a recovering federation alike.
        let invoice_amount = preflight(invoice, federation.record().network.into())?;
        let client = federation.client(true).await?;
        let available = balance_of(&client).await?;
        // The plan's fee dry-run needs the notes on hand to cover the whole contract (the
        // amount plus fees) and fails inside the primary module rather than reporting a
        // shortfall when they do not, so a balance that cannot even cover the invoice's own
        // amount is refused here first, against that amount: no fee has been quoted yet, which
        // is what `ErrorDetails::InsufficientBalance::required` documents.
        if available < invoice_amount {
            return Err(insufficient(invoice_amount, available));
        }
        let plan = match module(&client)? {
            #[cfg(feature = "v1-modules")]
            LnModule::V1(module) => v1::plan(&client, &module, invoice, invoice_amount).await?,
            LnModule::V2(module) => v2::plan(&client, &module, invoice, invoice_amount).await?,
        };
        if available < plan.total {
            return Err(insufficient(plan.total, available));
        }
        let issued = crate::db::now_millis();
        let expires_at = Timestamp::from_epoch_millis(
            issued
                .saturating_add(QUOTE_VALIDITY_MILLIS)
                .min(invoice.expires_at().epoch_millis()),
        );
        Ok(LnQuote::new(LnQuoteInner {
            federation_id: federation.id,
            invoice: invoice.clone(),
            invoice_amount,
            plan,
            expires_at,
        }))
    }
}

impl Lightning {
    /// Executes a quoted payment.
    ///
    /// The quote is consumed. Execution follows it exactly, same amount, same
    /// fee, same route, or does not happen:
    /// [`QuoteExpired`](crate::ErrorCode::QuoteExpired) if the quote's
    /// validity window has passed,
    /// [`QuoteChanged`](crate::ErrorCode::QuoteChanged) if something the
    /// quote depends on moved underneath it, such as the gateway withdrawing
    /// or changing its fee. Both mean the same thing to a caller: quote again
    /// and re-confirm with the user.
    ///
    /// The returned operation tracks the payment from funding to preimage. A
    /// payment that fails ends in a final state, not in an error from this
    /// call.
    ///
    /// The terms executed on are persisted as [`LnSendDetails`] before this
    /// call returns, so the invoice, the amounts, the fee and the route stay
    /// readable from [`Operation::details`](crate::Operation::details) after a
    /// restart and however the payment ends.
    ///
    /// # Errors
    ///
    /// [`QuoteExpired`](crate::ErrorCode::QuoteExpired),
    /// [`QuoteChanged`](crate::ErrorCode::QuoteChanged),
    /// [`NetworkMismatch`](crate::ErrorCode::NetworkMismatch) on a
    /// federation running testnet4, whose lightning module cannot pay a
    /// `tb` invoice at all,
    /// [`InsufficientBalance`](crate::ErrorCode::InsufficientBalance),
    /// [`GatewayUnavailable`](crate::ErrorCode::GatewayUnavailable),
    /// [`Recovering`](crate::ErrorCode::Recovering) while the federation's
    /// recovery is incomplete,
    /// [`NotSupported`](crate::ErrorCode::NotSupported),
    /// [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable),
    /// [`Timeout`](crate::ErrorCode::Timeout),
    /// [`Storage`](crate::ErrorCode::Storage),
    /// [`Internal`](crate::ErrorCode::Internal) for a failure this crate
    /// does not expect, which indicates a bug, and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn send(&self, quote: LnQuote) -> Result<Operation<LnSendState>> {
        self.send_authorized(&quote).await
    }

    /// The body of [`Lightning::send`], taking the quote by reference so the
    /// UniFFI-facing `send` (which can only ever hold a shared `Arc<LnQuote>`,
    /// never an owned one) can call it too, after checking the quote's
    /// single-use flag itself. Never reads or writes that flag: whether a
    /// quote has already been paid is a UniFFI-only concern, checked once at
    /// the boundary before this runs.
    pub(crate) async fn send_authorized(&self, quote: &LnQuote) -> Result<Operation<LnSendState>> {
        let federation = &self.inner.federation;
        let quote = &quote.inner;
        ensure_executable(quote, federation.id, crate::db::now_millis())?;
        // The guard is held across the re-check, the funding and the record write, which is what
        // `create_operation` requires of its caller.
        let client = federation.client(true).await?;
        match (module(&client)?, &quote.plan.terms) {
            #[cfg(feature = "v1-modules")]
            (LnModule::V1(module), Terms::V1 { gateway }) => {
                v1::send(federation, &client, &module, quote, gateway.clone()).await
            }
            (
                LnModule::V2(module),
                Terms::V2 {
                    gateway,
                    send_fee,
                    expiration_delta,
                },
            ) => {
                v2::send(
                    federation,
                    &client,
                    &module,
                    quote,
                    gateway.clone(),
                    *send_fee,
                    *expiration_delta,
                )
                .await
            }
            // The federation changed generation between the quote and now, which the
            // generation rule makes a different federation for every practical purpose.
            #[cfg(feature = "v1-modules")]
            _ => Err(Error::new(
                ErrorCode::QuoteChanged,
                "this federation's lightning module changed since the quote was issued",
            )),
        }
    }

    /// Issues an invoice payable into this federation.
    ///
    /// A gateway is selected and verified before the invoice exists, so an
    /// invoice this call returns is one someone can actually pay. The
    /// returned operation tracks the incoming payment through to the credit
    /// landing in the balance.
    ///
    /// `description` is embedded in the invoice and shown to the payer by
    /// their wallet.
    ///
    /// `amount` is what the payer is asked for. The invoice's face value is
    /// exactly this amount and the receive-side fee is taken out of it, so
    /// the credit that lands is slightly smaller. [`LnReceiveDetails`]
    /// records all three numbers.
    ///
    /// The invoice and its terms are persisted as [`LnReceiveDetails`] before
    /// this call returns, so the QR code can be re-displayed and the expiry
    /// counted down after a restart from nothing but the operation's id.
    ///
    /// # Errors
    ///
    /// [`InvalidInput`](crate::ErrorCode::InvalidInput) for a zero amount, a
    /// description the invoice format cannot carry, or an amount too small
    /// to cover the fee of claiming it,
    /// [`GatewayUnavailable`](crate::ErrorCode::GatewayUnavailable),
    /// [`Recovering`](crate::ErrorCode::Recovering) while the federation's
    /// recovery is incomplete,
    /// [`NotSupported`](crate::ErrorCode::NotSupported),
    /// [`FederationUnreachable`](crate::ErrorCode::FederationUnreachable),
    /// [`Timeout`](crate::ErrorCode::Timeout),
    /// [`Storage`](crate::ErrorCode::Storage),
    /// [`Internal`](crate::ErrorCode::Internal) for a failure this crate
    /// does not expect, which indicates a bug, and
    /// [`FederationClosed`](crate::ErrorCode::FederationClosed).
    pub async fn receive(&self, amount: Amount, description: &str) -> Result<LnReceive> {
        if amount == Amount::from_msats(0) {
            return Err(Error::new(
                ErrorCode::InvalidInput,
                "an invoice for nothing cannot be issued",
            ));
        }
        check_description(description)?;
        let federation = &self.inner.federation;
        let client = federation.client(true).await?;
        match module(&client)? {
            #[cfg(feature = "v1-modules")]
            LnModule::V1(module) => {
                v1::receive(federation, &client, &module, amount, description).await
            }
            LnModule::V2(module) => {
                v2::receive(federation, &client, &module, amount, description).await
            }
        }
    }

    /// Builds the facade for one federation. Handed out by `Federation::lightning`.
    pub(crate) fn new(federation: Arc<crate::federation::FederationInner>) -> Lightning {
        Lightning {
            inner: Arc::new(LightningInner { federation }),
        }
    }
}

/// A frozen, executable plan for one lightning payment.
///
/// Produced by [`Lightning::quote`] and consumed by [`Lightning::send`], whose
/// docs say exactly what is guaranteed to hold at execution. Everything a
/// user needs to approve is readable through the accessors below.
#[derive(Debug)]
// Crosses a UniFFI boundary as an opaque object rather than a plain record:
// a record crosses by value, so nothing would stop a caller from passing
// the same field values into `send` twice and paying twice. `used` gives it
// real interior state instead, claimed once through `claim` by the
// UniFFI `send` adapter in `ffi/lightning.rs`, so a second attempt fails
// with `QuoteExpired` the same way it is a compile error in plain Rust
// (`send` takes the quote by value). Behind the `uniffi` feature; absent
// from every other build, including plain Rust, where the type system
// already enforces single use.
#[cfg_attr(feature = "uniffi", derive(uniffi::Object))]
pub struct LnQuote {
    inner: LnQuoteInner,
    #[cfg(feature = "uniffi")]
    pub(crate) used: crate::ffi::QuoteClaim,
}

impl LnQuote {
    /// Wraps a frozen plan in a fresh, unclaimed quote.
    fn new(inner: LnQuoteInner) -> Self {
        Self {
            inner,
            #[cfg(feature = "uniffi")]
            used: crate::ffi::QuoteClaim::default(),
        }
    }
}

#[cfg_attr(feature = "uniffi", uniffi::export)]
impl LnQuote {
    /// The invoice's amount: what reaches the payee if the payment succeeds.
    pub fn invoice_amount(&self) -> Amount {
        self.inner.invoice_amount
    }

    /// The aggregate fee this payment will cost, on top of
    /// [`LnQuote::invoice_amount`].
    ///
    /// Every debit that funding the payment incurs is in this one number:
    /// the gateway's charge, the federation's own transaction fees and any
    /// value too small for a note denomination to represent. It is not zero
    /// on an internal route: no gateway means no gateway fee, but the
    /// federation transaction still has costs.
    ///
    /// [`LnQuote::fee_breakdown`] itemises this same number. This accessor
    /// is authoritative and the breakdown sums to it exactly.
    pub fn fee(&self) -> Amount {
        self.inner.plan.fee
    }

    /// The parts [`LnQuote::fee`] is made of, for an approval screen that
    /// itemises them.
    pub fn fee_breakdown(&self) -> LnFeeBreakdown {
        self.inner.plan.breakdown.clone()
    }

    /// The whole debit this payment will make against the balance:
    /// [`LnQuote::invoice_amount`] plus [`LnQuote::fee`].
    ///
    /// This is the number to show as "you will pay", and it is exact: the
    /// debit execution is authorised to make, not a ceiling or an estimate.
    /// A payment that would cost anything else is refused with
    /// [`QuoteChanged`](crate::ErrorCode::QuoteChanged), whose
    /// [`ErrorDetails::QuoteTermsChanged`](crate::ErrorDetails::QuoteTermsChanged)
    /// names this total and the one the payment would now cost, so the user
    /// re-approves a new number rather than quietly paying a different one.
    /// The same figure is what [`LnSendDetails::total`] records.
    ///
    /// "This much or nothing" is a statement about the authorised debit, not
    /// about what the balance does moment to moment. Executing the quote
    /// submits a transaction, and submitting one takes the notes that are to
    /// pay for it out of the spendable set before the federation has
    /// accepted anything, so a funding attempt the federation then rejects
    /// can remove value and restore it afterwards.
    ///
    /// Nothing else is ever debited than this total. What becomes of it when
    /// the payment does not succeed is the ending's to say rather than the
    /// quote's: [`LnSendState::Refunded`] is the one that promises no
    /// lasting debit, reported only once the value is spendable again, and
    /// [`LnSendState::Failed`] is the one that cannot promise it.
    pub fn total(&self) -> Amount {
        self.inner.plan.total
    }

    /// How this payment will be routed.
    pub fn route(&self) -> LightningRoute {
        self.inner.plan.route.clone()
    }

    /// When this quote stops being executable.
    ///
    /// Past this point [`Lightning::send`] fails with
    /// [`QuoteExpired`](crate::ErrorCode::QuoteExpired).
    pub fn expires_at(&self) -> Timestamp {
        self.inner.expires_at
    }
}

/// The parts [`LnQuote::fee`] is made of.
///
/// Obtained from [`LnQuote::fee_breakdown`], for an approval screen that
/// would rather say "1,050 msat of fees, of which 1,000 is the gateway's and
/// 50 the federation's" than show one unexplained lump.
///
/// The components sum to [`LnQuote::fee`] exactly. Take the total from that
/// accessor rather than adding these up, so the number on screen stays the
/// number the quote committed to even if a later release itemises the fee
/// more finely.
///
/// Any component may be zero. On [`LightningRoute::Internal`] the gateway
/// component always is. Zero components are reported as zero rather than
/// omitted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[non_exhaustive]
pub struct LnFeeBreakdown {
    /// The gateway's own charge for carrying the payment out to the lightning
    /// network. Zero on [`LightningRoute::Internal`].
    pub gateway: Amount,
    /// The lightning module's fee on the output that funds the payment.
    pub lightning_module: Amount,
    /// The primary module's fees for assembling the funding transaction: what
    /// it charges on the ecash inputs spent and on the change reissued.
    pub primary_module: Amount,
    /// Value lost to denominations: the part of the change too small for any
    /// note denomination to represent, which is therefore never reissued.
    ///
    /// Nobody charges it, but it leaves the balance and does not come back,
    /// so it belongs in the number a user approves.
    pub dust: Amount,
}

/// How a lightning payment is, or was, routed.
///
/// Available from the quote before paying and from the final state
/// afterwards. The distinction matters to a user: an internal payment pays
/// no gateway, and "this stayed inside the federation" is meaningful privacy
/// information.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum LightningRoute {
    /// The payee holds their invoice in this same federation, so the
    /// payment settles internally without touching the lightning network
    /// and without a gateway.
    Internal,
    /// The payment leaves the federation through a lightning gateway.
    Gateway {
        /// The gateway that carries, or carried, the payment.
        gateway_id: GatewayId,
    },
}

/// The result of [`Lightning::receive`]: the invoice to show, and the
/// operation tracking payment of it.
///
/// Everything on this value is also persisted as [`LnReceiveDetails`], so an
/// application that dropped it, or that is running again after a restart,
/// re-reads the invoice from
/// [`Operation::details`](crate::Operation::details) with nothing but the
/// operation's id.
#[derive(Debug)]
#[non_exhaustive]
pub struct LnReceive {
    /// The invoice to display, encode as a QR code, or send to the payer.
    pub invoice: Bolt11Invoice,
    /// Tracks the incoming payment through to the balance credit.
    pub operation: Operation<LnReceiveState>,
}

/// The lifecycle of an outgoing lightning payment.
///
/// One lifecycle covers both internally settled and gateway-routed
/// payments, so an application needs one payment screen.
///
/// The final states are drawn by what happened to the money.
/// [`Success`](Self::Success) means the payee was paid;
/// [`Refunded`](Self::Refunded) means the payment left no lasting debit and
/// the value is spendable again; [`Failed`](Self::Failed) means the payment
/// did not resolve into either. A payment has no cancellation: once sent it
/// runs to one of those endings.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum LnSendState {
    /// The payment has been accepted and is being funded.
    Created,
    /// The payment is funded and in flight: handed to the gateway, or
    /// committed internally.
    Funded,
    /// Final: the payee was paid and the [`Preimage`] proves it.
    Success {
        /// The payment preimage. It proves to anyone holding the invoice
        /// that it was paid.
        preimage: Preimage,
        /// The aggregate fee charged, as quoted by [`LnQuote::fee`].
        ///
        /// Also recorded as [`LnSendDetails::fee`], which stays readable for
        /// a payment that was refunded or failed.
        fee: Amount,
        /// How the payment was routed.
        ///
        /// Also recorded as [`LnSendDetails::route`].
        route: LightningRoute,
    },
    /// Final: the payment did not go through and the value it was
    /// authorised for is spendable again.
    ///
    /// This is the ordinary failure of a lightning payment: no route, the
    /// payee went away, the gateway gave up, or the federation rejected the
    /// transaction that would have funded it. What the endings have in
    /// common is the promise this state makes, which is about the balance
    /// now and not about the route taken to it: whatever the payment
    /// removed along the way, no part of it is still standing against the
    /// balance. The money is safe.
    ///
    /// Reaching that promise is not always instant, and this state waits
    /// for it. Funding a payment selects the notes that are to pay for it
    /// before consensus has accepted anything, so a rejected funding
    /// transaction leaves value that is neither spent nor yet spendable,
    /// and returning it is a later transaction of the mint's own. The
    /// payment stays non-final for as long as that runs. Only once it has
    /// settled, and settled in a way that establishes the value came back,
    /// is this state reported; a recovery that settles without
    /// establishing it ends the payment in [`Failed`](Self::Failed)
    /// instead.
    Refunded,
    /// Final: the payment failed in a way that did not resolve into a clean
    /// refund.
    ///
    /// Either the payment got far enough to be at risk and no refund
    /// followed, or its funding was rejected and the value that attempt
    /// removed could not be established as spendable again. Both mean the
    /// same thing to an application: this state cannot say where the money
    /// is, so read the balance rather than inferring one.
    Failed {
        /// Human-readable explanation. Diagnostic only, not a stable
        /// contract, and not something to match on.
        reason: String,
    },
}

impl crate::operation::sealed::Sealed for LnSendState {}

impl OperationState for LnSendState {
    fn is_final(&self) -> bool {
        match self {
            LnSendState::Created | LnSendState::Funded => false,
            LnSendState::Success { .. } | LnSendState::Refunded | LnSendState::Failed { .. } => {
                true
            }
        }
    }
}

/// The terms an outgoing lightning payment was executed on.
///
/// Read with [`Operation::details`](crate::Operation::details). Persisted
/// when [`Lightning::send`] creates the operation and never changed, so a
/// payment picked up after a restart, or one that was refunded or failed,
/// still has an invoice, amounts, a fee and a route to show.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[non_exhaustive]
pub struct LnSendDetails {
    /// The invoice this payment was authorised to pay.
    ///
    /// The payee, the payment hash, the description and the expiry all read
    /// back off it.
    pub invoice: Bolt11Invoice,
    /// The invoice's own amount: what the payee receives when the payment
    /// succeeds.
    pub invoice_amount: Amount,
    /// The aggregate fee the executed quote committed to, [`LnQuote::fee`].
    pub fee: Amount,
    /// The total the payment was authorised for, [`LnQuote::total`]: equal to
    /// [`invoice_amount`](LnSendDetails::invoice_amount) plus
    /// [`fee`](LnSendDetails::fee).
    ///
    /// This is a term, not an outcome. On [`LnSendState::Success`] it is what
    /// was debited; on [`LnSendState::Refunded`] it is what was at stake.
    /// The one exception is a payment quoted through a gateway that the
    /// module settled inside the federation after all, where the gateway's
    /// charge is known not to have applied and the rest of the fee is the
    /// quote's estimate, so this is an upper bound.
    ///
    /// Exact for an operation this SDK created, including one recovered
    /// after a restart, except for the residual case above.
    ///
    /// That residual case is never corrected: even once recovered after a
    /// restart, it still reports the quote's upper bound, not the settled
    /// figure.
    ///
    /// An estimate only for a log entry this SDK did not create.
    pub total: Amount,
    /// How the payment is routed, [`LnQuote::route`].
    pub route: LightningRoute,
    /// When the payment was started.
    ///
    /// The timestamp to sort and label a history row by. It is the moment
    /// the payment was committed, not the moment it settled.
    pub created_at: Timestamp,
}

impl crate::operation::sealed::Sealed for LnSendDetails {}

impl crate::operation::OperationDetails for LnSendDetails {}

impl crate::operation::DetailedOperationState for LnSendState {
    type Details = LnSendDetails;
}

/// The lifecycle of an incoming lightning payment.
///
/// The invoice to show and the expiry to count down to are in
/// [`LnReceiveDetails`], not in any state, so a receive screen can be rebuilt
/// from the operation's id alone.
///
/// Three endings other than [`Claimed`](Self::Claimed) are told apart:
/// [`Expired`](Self::Expired), the invoice lapsed unpaid;
/// [`Canceled`](Self::Canceled), the receive was called off before anything
/// was funded; and [`Failed`](Self::Failed), a payment got past "nobody paid"
/// and still produced no credit. Only the last warrants alarming a user.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Enum))]
#[non_exhaustive]
pub enum LnReceiveState {
    /// The invoice is being created and registered with the gateway.
    Created,
    /// The invoice exists and nobody has paid it yet.
    ///
    /// The invoice and its expiry are in [`LnReceiveDetails`].
    WaitingForPayment,
    /// Someone paid; the funds are being settled into the federation.
    ///
    /// A receive stays here while the SDK retries a claim the federation
    /// rejected. It only becomes [`Failed`](Self::Failed) once no further
    /// claim is possible.
    Funded,
    /// Final: the amount is in the spendable balance.
    ///
    /// The amount that landed is [`LnReceiveDetails::net_credit`], the
    /// invoice's face value less the receive-side fee.
    Claimed,
    /// Final: the receive was called off before anything was funded, for
    /// example because the gateway withdrew the offer.
    Canceled {
        /// Human-readable explanation. Diagnostic only, not a stable
        /// contract, and not something to match on.
        reason: String,
    },
    /// Final: the invoice's expiry passed without it being paid.
    Expired,
    /// Final: a payment got past "nobody paid" and no ecash was issued for
    /// it.
    ///
    /// The amount is not in the balance and will not arrive by waiting.
    /// Either a confirmed payment did not become spendable notes and the
    /// payer is out of pocket, or the protocol went wrong on a funded
    /// contract and the payment was unwound before anyone was paid. The
    /// application cannot tell the two apart from this state. Render it as
    /// an error the user should report, not as an expired invoice.
    Failed,
}

impl crate::operation::sealed::Sealed for LnReceiveState {}

impl OperationState for LnReceiveState {
    fn is_final(&self) -> bool {
        match self {
            LnReceiveState::Created
            | LnReceiveState::WaitingForPayment
            | LnReceiveState::Funded => false,
            LnReceiveState::Claimed
            | LnReceiveState::Canceled { .. }
            | LnReceiveState::Expired
            | LnReceiveState::Failed => true,
        }
    }
}

/// The invoice an incoming lightning payment was issued for, and its terms.
///
/// Read with [`Operation::details`](crate::Operation::details). Persisted
/// when [`Lightning::receive`] creates the operation and never changed, so a
/// receive screen can re-display the same QR code and resume the same
/// countdown after a restart from the operation's id alone.
///
/// # Which amount is which
///
/// The fee is deducted from the invoice, not added on top of it. The
/// invoice's face value is exactly what [`Lightning::receive`] was asked for,
/// and the receive-side fee comes out of it:
///
/// ```text
/// invoice_amount == requested_amount == net_credit + fee
/// ```
///
/// All three amounts are recorded so a caller can render "you asked for X,
/// the payer pays Y, you receive Z" without doing the arithmetic.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "uniffi", derive(uniffi::Record))]
#[non_exhaustive]
pub struct LnReceiveDetails {
    /// The invoice that was issued, the same value [`LnReceive::invoice`]
    /// returned.
    pub invoice: Bolt11Invoice,
    /// The description embedded in the invoice, as it was passed to
    /// [`Lightning::receive`].
    ///
    /// Kept separately because an invoice may carry only a hash of its
    /// description, in which case
    /// [`Bolt11Invoice::description`](crate::Bolt11Invoice::description) has
    /// nothing to return.
    pub description: String,
    /// The amount asked of [`Lightning::receive`].
    pub requested_amount: Amount,
    /// The invoice's face value: what the payer is asked to pay.
    ///
    /// Equal to [`requested_amount`](LnReceiveDetails::requested_amount), and
    /// to [`net_credit`](LnReceiveDetails::net_credit) plus
    /// [`fee`](LnReceiveDetails::fee).
    pub invoice_amount: Amount,
    /// The receive-side fee: the gateway's charge for taking the payment in,
    /// plus what the federation charges to issue the ecash for it.
    ///
    /// This is the whole difference between what the payer pays and what
    /// lands; no other deduction appears later. It can be zero but usually is
    /// not, since issuing the notes is itself a federation transaction.
    ///
    /// Exact for an operation this SDK created, even one recovered after a
    /// restart; a record rebuilt from a log entry this SDK did not create
    /// has no fee to recover and reports zero.
    pub fee: Amount,
    /// What lands in the spendable balance:
    /// [`invoice_amount`](LnReceiveDetails::invoice_amount) minus
    /// [`fee`](LnReceiveDetails::fee).
    ///
    /// The number to show as "you will receive".
    pub net_credit: Amount,
    /// The gateway that agreed to take the payment in, if there was one.
    ///
    /// `None` means no gateway took part, not that the gateway is unknown.
    pub gateway_id: Option<GatewayId>,
    /// When the invoice stops being payable.
    ///
    /// The countdown to render beside the QR code, and the moment after which
    /// [`LnReceiveState::Expired`] is the ending to expect.
    pub expires_at: Timestamp,
    /// When the receive was started.
    ///
    /// The timestamp to sort and label a history row by.
    pub created_at: Timestamp,
}

impl crate::operation::sealed::Sealed for LnReceiveDetails {}

impl crate::operation::OperationDetails for LnReceiveDetails {}

impl crate::operation::DetailedOperationState for LnReceiveState {
    type Details = LnReceiveDetails;
}

/// The federation this facade operates on.
///
/// Held rather than a lightning-module handle, because a facade outlives the client behind it: a
/// call on a closed federation has to report `FederationClosed` rather than find nothing to talk
/// to.
#[derive(Debug)]
struct LightningInner {
    federation: Arc<crate::federation::FederationInner>,
}

/// A quote's frozen plan: the invoice, the amount it names, the fee and its parts, the route, and
/// the upstream terms the fee was computed from, so that `send` can tell whether they moved.
#[derive(Debug)]
pub(super) struct LnQuoteInner {
    /// The federation the quote was made against. A quote is refused on any other.
    pub(super) federation_id: config::FederationId,
    pub(super) invoice: Bolt11Invoice,
    pub(super) invoice_amount: Amount,
    pub(super) plan: Plan,
    pub(super) expires_at: Timestamp,
}

/// What a payment will cost and how it will go, for either module generation.
#[derive(Debug)]
pub(super) struct Plan {
    pub(super) breakdown: LnFeeBreakdown,
    /// The sum of `breakdown`.
    pub(super) fee: Amount,
    /// The invoice amount plus `fee`.
    pub(super) total: Amount,
    pub(super) route: LightningRoute,
    pub(super) terms: Terms,
}

/// The upstream inputs a plan was computed from. `send` recomputes the plan from the same
/// inputs read again and refuses on any difference in the total.
#[derive(Debug)]
pub(super) enum Terms {
    /// v1: the gateway the payment goes out through, or `None` for an internal payment.
    ///
    /// Boxed: `LightningGateway` is large enough on its own to make this the dominant variant,
    /// which `clippy::large_enum_variant` flags across every `Terms` value, most of which carry
    /// no gateway at all.
    #[cfg(feature = "v1-modules")]
    V1 {
        gateway: Option<Box<fedimint_ln_common::LightningGateway>>,
    },
    /// lnv2: the gateway's API and the fee schedule it quoted for this invoice.
    V2 {
        gateway: SafeUrl,
        send_fee: PaymentFee,
        expiration_delta: u64,
    },
}

/// How long a quote stays executable after it is issued, unless the invoice expires first.
const QUOTE_VALIDITY_MILLIS: u64 = 60_000;

/// The expiry every invoice this facade issues carries. lnv2 refuses anything over one day
/// (`MAX_INVOICE_EXPIRY_SECS` in fedimint-lnv2-common's gateway_api.rs).
pub(super) const INVOICE_EXPIRY_SECS: u32 = 3_600;

/// The longest description a BOLT11 invoice can carry, in bytes: 1023 five-bit groups
/// (lightning-invoice-0.34.1/src/lib.rs:1676-1686, `Description::new`).
const MAX_DESCRIPTION_BYTES: usize = 639;

/// The lightning module the live client has, whichever generation it is.
enum LnModule<'a> {
    #[cfg(feature = "v1-modules")]
    V1(ClientModuleInstance<'a, fedimint_ln_client::LightningClientModule>),
    V2(ClientModuleInstance<'a, fedimint_lnv2_client::LightningClientModule>),
}

/// Picks the generation by asking the client, not the stored record: a facade obtained while a
/// module was present and used after the configuration dropped it is the `NotSupported` case.
fn module(client: &Client) -> Result<LnModule<'_>> {
    if let Ok(module) = client.get_first_module::<fedimint_lnv2_client::LightningClientModule>() {
        return Ok(LnModule::V2(module));
    }
    #[cfg(feature = "v1-modules")]
    if let Ok(module) = client.get_first_module::<fedimint_ln_client::LightningClientModule>() {
        return Ok(LnModule::V1(module));
    }
    Err(Error::new(
        ErrorCode::NotSupported,
        "this federation no longer has a lightning module",
    ))
}

/// The checks every quote runs before anything touches the network, in the documented order:
/// amountless first, then the network, then expiry.
fn preflight(invoice: &Bolt11Invoice, network: Network) -> Result<Amount> {
    let Some(amount) = invoice.amount() else {
        return Err(Error::new(
            ErrorCode::AmountlessInvoice,
            "this invoice names no amount and cannot be paid through fedimint",
        ));
    };
    check_network(invoice, network)?;
    if invoice.is_expired() {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            "this invoice has already expired",
        ));
    }
    Ok(amount)
}

/// Every network a BOLT11 currency class could stand for: `tb` is both public testnets, and a
/// class this crate cannot name (simnet) is the empty set, which still proves a mismatch.
pub(super) fn compatible_networks(from_invoice: Option<Network>) -> Vec<Network> {
    match from_invoice {
        Some(Network::Testnet) => vec![Network::Testnet, Network::Testnet4],
        Some(network) => vec![network],
        None => Vec::new(),
    }
}

fn check_network(invoice: &Bolt11Invoice, expected: Network) -> Result<()> {
    let compatible = compatible_networks(invoice.network());
    if compatible.contains(&expected) {
        return Ok(());
    }
    let observed_prefix = invoice.observed_prefix();
    Err(Error::with_details(
        ErrorCode::NetworkMismatch,
        format!(
            "the invoice is for {observed_prefix} but the federation runs on {}",
            expected.as_str()
        ),
        ErrorDetails::NetworkMismatch {
            expected,
            compatible,
            observed_prefix,
        },
    ))
}

fn check_description(description: &str) -> Result<()> {
    if description.len() > MAX_DESCRIPTION_BYTES {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            format!(
                "the description exceeds the {MAX_DESCRIPTION_BYTES} bytes an invoice can carry"
            ),
        ));
    }
    Ok(())
}

/// Refuses a quote made for another federation or past its window.
fn ensure_executable(
    quote: &LnQuoteInner,
    federation_id: config::FederationId,
    now_millis: u64,
) -> Result<()> {
    if quote.federation_id != federation_id {
        return Err(Error::new(
            ErrorCode::InvalidInput,
            "this quote was issued by another federation",
        ));
    }
    if now_millis > quote.expires_at.epoch_millis() {
        return Err(quote_expired(quote.expires_at, false));
    }
    Ok(())
}

/// Assembles a plan from the gateway's charge, the lightning module's own fee on the explicit
/// output (or input), and the shared fee quote, whose `output` (or `input`) total already
/// includes that explicit fee (`fedimint-client/src/client.rs:897-967`): the primary module's
/// share is what is left of the quote's input and output fees once the lightning module's
/// explicit fee is taken back out.
pub(super) fn plan_of(
    gateway: Amount,
    lightning_module: Amount,
    quote: &FeeQuote,
    invoice_amount: Amount,
    route: LightningRoute,
    terms: Terms,
) -> Result<Plan> {
    let input = from_upstream(quote.input.get_bitcoin());
    let output = from_upstream(quote.output.get_bitcoin());
    let dust = from_upstream(quote.dust.get_bitcoin());
    let primary_module = add(input, output)?
        .checked_sub(lightning_module)
        .ok_or_else(|| {
            Error::new(
                ErrorCode::Internal,
                "the fee quote is smaller than the lightning module's own fee",
            )
        })?;
    let breakdown = LnFeeBreakdown {
        gateway,
        lightning_module,
        primary_module,
        dust,
    };
    let fee = add(add(add(gateway, lightning_module)?, primary_module)?, dust)?;
    let total = add(invoice_amount, fee)?;
    Ok(Plan {
        breakdown,
        fee,
        total,
        route,
        terms,
    })
}

/// What an insufficient-balance refusal means at a fee-quote call site.
///
/// Funding a send is a balance problem: the wallet cannot cover the payment. Funding a
/// receive's claim fee is an amount problem instead: the wallet being asked to front the
/// shortfall is itself the symptom that the claim fee exceeds the amount being received.
pub(super) enum Shortfall {
    /// Report the refusal as
    /// [`ErrorCode::InsufficientBalance`](crate::ErrorCode::InsufficientBalance).
    Balance,
    /// Report the refusal as [`ErrorCode::InvalidInput`](crate::ErrorCode::InvalidInput).
    Amount,
}

/// Turns a fee-quote dry run's failure into the [`Error`] it represents, for the four call sites
/// (v1's and v2's `terms_for` and `receive`) that run one.
///
/// `shortfall` says what an insufficient-balance refusal means at the caller's call site.
/// `required` is the amount the failed quote was for, reported beside the balance when
/// `shortfall` is [`Shortfall::Balance`]. `context` names the quote for the message of any other
/// failure.
pub(super) async fn fee_quote_failure(
    client: &Client,
    err: &TransactionSubmitError,
    shortfall: Shortfall,
    required: Amount,
    context: &str,
) -> Error {
    // The balance is read only for the one refusal that reports it. A read that fails must not
    // hide the refusal already found, which then goes out without figures.
    let available = match shortfall {
        Shortfall::Balance if err.is_insufficient_funds() => balance_of(client).await.ok(),
        _ => None,
    };
    fee_quote_refusal(err, shortfall, required, available, context)
}

/// What [`fee_quote_failure`] reports, given the balance it read. Pure so the mapping can be
/// checked without a live `Client`.
// The dry run balances the funding transaction against the real notes and fails inside the
// primary module when they cannot cover it, which both mint generations report as
// `TransactionSubmitError::InsufficientFunds`. The amounts that error carries are not the
// operation's. The v1 mint first sets aside the notes it consolidates
// (`fedimint-mint-client/src/lib.rs:1097-1118`), so its `requested_amount` is only what was left
// to fund after those, and its `total_amount` is how much of that the remaining notes covered
// (`fedimint-mint-client/src/lib.rs:3033-3038`), not the wallet's balance. The error therefore
// only identifies the refusal, and the figures reported are this facade's own.
fn fee_quote_refusal(
    err: &TransactionSubmitError,
    shortfall: Shortfall,
    required: Amount,
    available: Option<Amount>,
    context: &str,
) -> Error {
    if !err.is_insufficient_funds() {
        return internal(format!("{context}: {}", err.fmt_compact()));
    }
    match shortfall {
        Shortfall::Balance => short_of(required, available),
        Shortfall::Amount => amount_too_small(),
    }
}

/// A wallet that cannot fund a payment costing `required`.
///
/// `available` is the balance, when it could be read. The two are reported as
/// [`ErrorDetails::InsufficientBalance`] only when they show the shortfall.
// `required` is what the caller could price. When the mint's own funding fee is what tips the
// balance over, that figure is at or under the balance, and the pair would contradict the
// refusal it accompanies. The refusal then carries no figures, as it does when the balance is
// not known.
pub(super) fn short_of(required: Amount, available: Option<Amount>) -> Error {
    match available {
        Some(available) if available < required => insufficient(required, available),
        _ => Error::new(
            ErrorCode::InsufficientBalance,
            "the balance cannot cover this payment and the fees of funding it",
        ),
    }
}

pub(super) fn to_upstream(amount: Amount) -> fedimint_core::Amount {
    fedimint_core::Amount::from_msats(amount.msats())
}

pub(super) fn from_upstream(amount: fedimint_core::Amount) -> Amount {
    Amount::from_msats(amount.msats)
}

pub(super) fn add(left: Amount, right: Amount) -> Result<Amount> {
    left.checked_add(right)
        .ok_or_else(|| Error::new(ErrorCode::Internal, "an amount overflowed"))
}

pub(super) fn quote_changed(quoted_total: Amount, current_total: Amount) -> Error {
    Error::with_details(
        ErrorCode::QuoteChanged,
        format!(
            "the payment would now debit {} msat instead of the quoted {} msat",
            current_total.msats(),
            quoted_total.msats()
        ),
        ErrorDetails::QuoteTermsChanged {
            quoted_total,
            current_total,
        },
    )
}

pub(super) fn quote_expired(expires_at: Timestamp, already_executed: bool) -> Error {
    let message = if already_executed {
        "this invoice has already been paid or is being paid"
    } else {
        "this quote is no longer executable; quote again"
    };
    Error::with_details(
        ErrorCode::QuoteExpired,
        message,
        ErrorDetails::QuoteExpired {
            expires_at,
            already_executed,
        },
    )
}

pub(super) fn insufficient(required: Amount, available: Amount) -> Error {
    Error::with_details(
        ErrorCode::InsufficientBalance,
        format!(
            "the payment needs {} msat but only {} msat is spendable",
            required.msats(),
            available.msats()
        ),
        ErrorDetails::InsufficientBalance {
            required,
            available,
        },
    )
}

/// A receive whose claim fee would exceed the amount being received.
pub(super) fn amount_too_small() -> Error {
    Error::new(
        ErrorCode::InvalidInput,
        "the amount is too small to cover the fees of claiming it",
    )
}

// Neither lightning generation can name testnet4 as such, so a testnet4 federation's module
// refuses a `tb` invoice as an unrelated failure rather than the network mismatch it is: lnv2
// compares the configured network to the invoice's BOLT11 currency class strictly
// (`self.cfg.network != invoice.currency().into()`,
// `fedimint-lnv2-client/src/lib.rs:640`), and `Currency::BitcoinTestnet` converts only to
// `bitcoin::Network::Testnet`; v1 converts the configured network through lightning-invoice's
// `From<bitcoin::Network> for Currency` (`lightning-invoice-0.34.1/src/lib.rs:453-465`), which
// has no `Testnet4` arm and falls to a `_` arm yielding `Currency::Regtest`, so its own check
// (`fedimint-ln-client/src/lib.rs:850-858`) never matches a `tb` invoice either. Tracked
// upstream as fedimint/fedimint#9100; both generations report this refusal with the same
// detail `check_network` would have produced, rather than the SDK working around it.
pub(super) fn network_refusal(quote: &LnQuoteInner, expected: Network) -> Error {
    Error::with_details(
        ErrorCode::NetworkMismatch,
        "the lightning module refused the invoice's network",
        ErrorDetails::NetworkMismatch {
            expected,
            compatible: compatible_networks(quote.invoice.network()),
            observed_prefix: quote.invoice.observed_prefix(),
        },
    )
}

pub(super) fn gateway_unavailable(cause: impl core::fmt::Display) -> Error {
    Error::new(
        ErrorCode::GatewayUnavailable,
        format!("no usable lightning gateway: {cause}"),
    )
}

pub(super) fn unreachable(cause: impl core::fmt::Display) -> Error {
    Error::new(
        ErrorCode::FederationUnreachable,
        format!("the federation did not answer: {cause}"),
    )
}

pub(super) fn internal(cause: impl core::fmt::Display) -> Error {
    Error::new(ErrorCode::Internal, cause.to_string())
}

/// An upstream subscription that could not be opened, for either generation's driver.
pub(super) fn subscribe_error<E>(cause: E) -> Error
where
    E: std::error::Error,
{
    Error::new(
        ErrorCode::Internal,
        format!(
            "could not follow this operation upstream: {}",
            cause.fmt_compact()
        ),
    )
}

/// The spendable balance, as `Federation::balance` reads it.
pub(super) async fn balance_of(client: &Client) -> Result<Amount> {
    client
        .get_balance_for_btc()
        .await
        .map(from_upstream)
        .map_err(|err| {
            internal(format!(
                "this federation cannot report a balance: {}",
                err.fmt_compact()
            ))
        })
}

pub(super) fn now() -> Timestamp {
    Timestamp::from_epoch_millis(crate::db::now_millis())
}

/// Realistic lightning records for other modules' tests, so a test elsewhere does not have to
/// hand-assemble one.
//
// At file scope rather than inside `mod tests`, because a `mod tests` is private to its own
// file and the page walk's own tests (`src/activity/page.rs`) need these too.
#[cfg(test)]
pub(crate) mod fixtures;

#[cfg(test)]
mod tests;
