//! The lnv2 lightning module: mappings, subscriptions, and the facade operations.

use std::sync::Arc;

use fedimint_client::Client;
use fedimint_client_module::ClientModuleInstance;
use fedimint_core::core::OperationId;
use fedimint_core::util::{BoxStream, FmtCompact, SafeUrl};
use fedimint_lnv2_client::{
    LightningClientModule, LightningOperationMeta, ReceiveError, ReceiveOperationState,
    ReceiveWithTermsError, SelectGatewayError, SendOperationMeta, SendOperationState,
    SendPaymentError, SendWithTermsError,
};
use fedimint_lnv2_common::gateway_api::{PaymentFee, RoutingInfo};
use fedimint_lnv2_common::{Bolt11InvoiceDescription, LightningInvoice};
use futures::StreamExt;

use super::driver::{LnReceiveDriver, LnSendDriver, SendStep, through_settle, until_final};
use super::wire::{self, PHASE_FUNDED};
use super::{
    INVOICE_EXPIRY_SECS, LnQuoteInner, Plan, Shortfall, Terms, add, amount_too_small, balance_of,
    fee_quote_failure, from_upstream, gateway_unavailable, insufficient, internal, network_refusal,
    now, plan_of, quote_changed, quote_expired, short_of, subscribe_error, to_upstream,
    unreachable,
};
use crate::federation::FederationInner;
use crate::operation::{Backfilled, Driver, custom_meta, from_custom_meta, kinds, record_phase_in};
use crate::{
    Amount, Bolt11Invoice, Error, ErrorCode, GatewayId, LightningRoute, LnReceive,
    LnReceiveDetails, LnReceiveState, LnSendDetails, LnSendState, Network, Operation, Preimage,
    Result, Timestamp,
};

// lnv2 `SendOperationState` onto a `SendStep`. `Failure` means two things: the funding
// transaction was refused (before `Funded`) or the refund of a funded contract failed (after it,
// so `Failed`). After a restart the persisted phase is what tells them apart. `Refunding` is in
// progress, not final.
//
// The funding-refused half is not an ending here. The transaction that was refused had already
// selected the notes that were to pay for the contract, and putting them back is a later
// transaction of the mint's own, so the send stays non-final until that settles and the ending
// comes from what it established. `Refunded` is the contract's own refund, which lnv2 reports
// only once it went through, so that one ends the send directly.
//
// | upstream        | phase reached   | here                        |
// | --------------- | --------------- | --------------------------- |
// | `Funding`       | any             | `Created`                   |
// | `Funded`        | any             | `Funded`                    |
// | `Refunding`     | any             | `Funded`                    |
// | `Success`       | any             | `Success`                   |
// | `Refunded`      | any             | `Refunded`                  |
// | `Failure`       | before `Funded` | settle the inputs, then end |
// | `Failure`       | at/after        | `Failed`                    |
pub(super) fn map_send(
    state: &SendOperationState,
    funded_before: bool,
    fee: Amount,
    route: &LightningRoute,
) -> SendStep {
    match state {
        SendOperationState::Funding => SendStep::State(LnSendState::Created),
        SendOperationState::Funded | SendOperationState::Refunding => {
            SendStep::State(LnSendState::Funded)
        }
        SendOperationState::Success(preimage) => SendStep::State(LnSendState::Success {
            preimage: Preimage::from_bytes(*preimage),
            fee,
            route: route.clone(),
        }),
        SendOperationState::Refunded => SendStep::State(LnSendState::Refunded),
        SendOperationState::Failure if funded_before => SendStep::State(LnSendState::Failed {
            reason: "the payment's contract could not be refunded".to_owned(),
        }),
        SendOperationState::Failure => SendStep::FundingRejected,
    }
}

/// The phase an upstream state proves was reached.
pub(super) fn send_phase(state: &SendOperationState) -> u32 {
    match state {
        SendOperationState::Funded
        | SendOperationState::Refunding
        | SendOperationState::Success(_)
        | SendOperationState::Refunded => PHASE_FUNDED,
        SendOperationState::Funding | SendOperationState::Failure => 0,
    }
}

/// The lnv2 module on a live client, or `NotSupported` when the federation dropped it.
pub(super) fn module_of(
    client: &Client,
) -> Result<ClientModuleInstance<'_, LightningClientModule>> {
    client
        .get_first_module::<LightningClientModule>()
        .map_err(|_| {
            Error::new(
                ErrorCode::NotSupported,
                "this federation no longer has an lnv2 lightning module",
            )
        })
}

/// A fresh stream over an lnv2 send, persisting the funded phase the moment it is seen.
pub(super) async fn subscribe_send(
    federation: &FederationInner,
    id: OperationId,
    phase: u32,
    details: &LnSendDetails,
) -> Result<BoxStream<'static, Result<LnSendState>>> {
    let client = federation.client(false).await?;
    let module = module_of(&client)?;
    let upstream = module
        .subscribe_send_operation_state_updates(id)
        .await
        .map_err(subscribe_error)?
        .into_stream();
    let db = federation.db();
    let fee = details.fee;
    let route = details.route.clone();
    let steps = upstream.scan((phase, db), move |(phase, db), state| {
        let reached = send_phase(&state);
        let advance = reached > *phase;
        if advance {
            *phase = reached;
        }
        let mapped = map_send(&state, *phase >= PHASE_FUNDED, fee, &route);
        let db = db.clone();
        async move {
            if advance && let Err(err) = record_phase_in(&db, id, reached).await {
                return Some(Err(err));
            }
            Some(Ok(mapped))
        }
    });
    // The stream is `'static` and outlives this call, so it carries the way back to the
    // federation rather than the federation itself; see `through_settle`.
    let stream = through_settle(steps, federation.sdk.clone(), federation.id, id);
    Ok(until_final(stream))
}

// lnv2 `ReceiveOperationState` onto `LnReceiveState`. Direct: lnv2 names its stages.
//
// | upstream       | here                |
// | -------------- | ------------------- |
// | `Pending`      | `WaitingForPayment` |
// | `Claiming`     | `Funded`            |
// | `Claimed`      | `Claimed`           |
// | `Expired`      | `Expired`           |
// | `Failure`      | `Failed`            |
// | `Uneconomical` | `Failed`            |
pub(super) fn map_receive(state: &ReceiveOperationState) -> LnReceiveState {
    match state {
        ReceiveOperationState::Pending => LnReceiveState::WaitingForPayment,
        ReceiveOperationState::Claiming => LnReceiveState::Funded,
        ReceiveOperationState::Claimed => LnReceiveState::Claimed,
        ReceiveOperationState::Expired => LnReceiveState::Expired,
        ReceiveOperationState::Failure | ReceiveOperationState::Uneconomical => {
            LnReceiveState::Failed
        }
    }
}

/// A fresh stream over an lnv2 receive. The funded phase is recorded for symmetry with v1, though
/// no lnv2 receive mapping reads it.
pub(super) async fn subscribe_receive(
    federation: &FederationInner,
    id: OperationId,
    phase: u32,
) -> Result<BoxStream<'static, Result<LnReceiveState>>> {
    let client = federation.client(false).await?;
    let module = module_of(&client)?;
    let upstream = module
        .subscribe_receive_operation_state_updates(id)
        .await
        .map_err(subscribe_error)?
        .into_stream();
    let db = federation.db();
    let stream = upstream.scan((phase, db), move |(phase, db), state| {
        let mapped = map_receive(&state);
        let advance = matches!(mapped, LnReceiveState::Funded) && *phase < PHASE_FUNDED;
        if advance {
            *phase = PHASE_FUNDED;
        }
        let db = db.clone();
        async move {
            if advance && let Err(err) = record_phase_in(&db, id, PHASE_FUNDED).await {
                return Some(Err(err));
            }
            Some(Ok(mapped))
        }
    });
    Ok(until_final(stream))
}

/// Plans an lnv2 payment: the gateway the module would pick for this invoice, its fee schedule
/// for it, and the shared quote for funding the contract.
pub(super) async fn plan(
    client: &Client,
    module: &LightningClientModule,
    invoice: &Bolt11Invoice,
    amount: Amount,
) -> Result<Plan> {
    let (gateway, routing) = module
        .select_gateway(Some(invoice.inner().clone()))
        .await
        .map_err(select_error)?;
    let (send_fee, expiration_delta) = routing.send_parameters(invoice.inner());
    terms_for(
        client,
        module,
        amount,
        gateway,
        &routing,
        send_fee,
        expiration_delta,
    )
    .await
}

/// Prices a payment through `gateway` on the given schedule. lnv2 has no internal route: a payee
/// on the same gateway is a direct swap, still through the gateway.
async fn terms_for(
    client: &Client,
    module: &LightningClientModule,
    amount: Amount,
    gateway: SafeUrl,
    routing: &RoutingInfo,
    send_fee: PaymentFee,
    expiration_delta: u64,
) -> Result<Plan> {
    let (contract_amount, gateway_fee) = send_contract_and_gateway_fee(amount, send_fee)?;
    // The dry run balances the transaction against the real notes, so it fails when they
    // cannot cover the contract; that is reported as the balance problem it is, on either mint
    // generation this module can run against.
    let quote = match module.send_fee_quote(to_upstream(contract_amount)).await {
        Ok(quote) => quote,
        Err(err) => {
            return Err(fee_quote_failure(
                client,
                &err,
                Shortfall::Balance,
                contract_amount,
                "could not quote the funding fee",
            )
            .await);
        }
    };
    let lightning_module = from_upstream(
        fee_consensus(client)
            .await?
            .fee(to_upstream(contract_amount)),
    );
    plan_of(
        gateway_fee,
        lightning_module,
        &quote,
        amount,
        LightningRoute::Gateway {
            gateway_id: GatewayId::from_upstream(routing.module_public_key),
        },
        Terms::V2 {
            gateway,
            send_fee,
            expiration_delta,
        },
    )
}

/// The lnv2 module's fee consensus, from the client's decoded configuration: the module keeps
/// its own copy private.
async fn fee_consensus(client: &Client) -> Result<fedimint_lnv2_common::config::FeeConsensus> {
    let config = client.config().await;
    let (_, config) = config
        .get_first_module_by_kind::<fedimint_lnv2_common::config::LightningClientConfig>("lnv2")
        .map_err(|err| {
            Error::new(
                ErrorCode::NotSupported,
                format!(
                    "this federation's lnv2 configuration is unreadable: {}",
                    err.fmt_compact()
                ),
            )
        })?;
    Ok(config.fee_consensus.clone())
}

/// Executes an lnv2 quote: asks the gateway for its schedule again, refuses on drift, funds,
/// records.
pub(super) async fn send(
    federation: &Arc<FederationInner>,
    client: &Client,
    module: &LightningClientModule,
    quote: &LnQuoteInner,
    gateway: SafeUrl,
    send_fee: PaymentFee,
    expiration_delta: u64,
) -> Result<Operation<LnSendState>> {
    // The module derives this invoice's operation id independently of the gateway or fee
    // schedule (`fedimint-lnv2-client/src/lib.rs:650-653`) and later refuses a duplicate
    // attempt against it with `DuplicatePaymentAttempt`, which `send_error` below maps to the
    // same `QuoteExpired` this reports. Checking first, before the gateway is asked to
    // re-quote, keeps an already-paid or still-in-flight invoice from being reported as a
    // quote whose terms moved: paying the first quote can change the fee a second quote for
    // the same invoice would be re-priced at.
    let id = OperationId::from_encodable(&(quote.invoice.inner().clone(), 0u64));
    if client.operation_exists(id).await {
        return Err(quote_expired(quote.expires_at, true));
    }
    // Checked again here, after the already-executed check above and before the gateway is
    // re-quoted below: the balance can drop between a quote and this call, and it must be asked
    // whether the invoice was already paid before it is asked whether the balance still covers
    // it, or a second quote for an already-paid invoice is misreported as a shortfall instead of
    // the truth. Upstream's `send_with_terms` below binds the gateway's terms, but the funding
    // notes are still selected inside it: the mint's fees and the dust the re-quote computes are
    // therefore only the figures for the balance at this moment, and a wallet whose notes change
    // in the same instant can still fund at a different figure. That remainder is tracked as
    // fedimint/fedimint#9098.
    let available = balance_of(client).await?;
    if available < quote.plan.total {
        return Err(insufficient(quote.plan.total, available));
    }
    let Some(routing) = module
        .routing_info(&gateway)
        .await
        .map_err(|err| gateway_unavailable(err.fmt_compact()))?
    else {
        return Err(Error::new(
            ErrorCode::QuoteChanged,
            "the quoted gateway no longer serves this federation",
        ));
    };
    let current = routing.send_parameters(quote.invoice.inner());
    let fresh = terms_for(
        client,
        module,
        quote.invoice_amount,
        gateway.clone(),
        &routing,
        current.0,
        current.1,
    )
    .await?;
    if current != (send_fee, expiration_delta) || fresh.total != quote.plan.total {
        return Err(quote_changed(quote.plan.total, fresh.total));
    }
    let details = crate::LnSendDetails {
        invoice: quote.invoice.clone(),
        invoice_amount: quote.invoice_amount,
        fee: quote.plan.fee,
        total: quote.plan.total,
        route: quote.plan.route.clone(),
        created_at: now(),
    };
    // Carried inside upstream's own metadata so a record rebuilt from the log after a crash
    // between upstream's commit and the SDK's write (`federation.create_operation` below) has
    // the exact quoted terms, not just the contract amount the log entry gives on its own.
    let id = match module
        .send_with_terms(
            quote.invoice.inner().clone(),
            gateway.clone(),
            send_fee,
            expiration_delta,
            custom_meta(&wire::LnSendDetailsWire::from(&details))?,
        )
        .await
    {
        Ok(id) => id,
        Err(SendWithTermsError::Send(inner)) => {
            // The balance covered the quoted total when it was checked above, so a funding
            // shortfall here means it moved since: it is read again for that one refusal, and
            // a read that fails leaves the refusal without figures rather than hiding it.
            let available = match &inner {
                SendPaymentError::InsufficientFunds(_) => balance_of(client).await.ok(),
                _ => None,
            };
            return Err(send_error(
                inner,
                quote,
                federation.record().network.into(),
                available,
            ));
        }
        // Upstream re-checked the gateway's terms itself, right before funding, and found them
        // different from the ones just passed: the same drift the `routing_info` re-check above
        // guards against, just caught a moment later. Reported the same way, at the terms
        // upstream says are current now.
        Err(SendWithTermsError::TermsChanged {
            send_fee,
            expiration_delta,
        }) => {
            let actual = terms_for(
                client,
                module,
                quote.invoice_amount,
                gateway.clone(),
                &routing,
                send_fee,
                expiration_delta,
            )
            .await?;
            return Err(quote_changed(quote.plan.total, actual.total));
        }
        // `SendWithTermsError` is `#[non_exhaustive]`; a variant added upstream after this was
        // written carries no case this SDK can act on, so it is reported as unexpected rather
        // than silently folded into one of the arms above.
        Err(other) => return Err(internal(other.fmt_compact())),
    };
    federation
        .create_operation(
            id,
            kinds::LN_SEND,
            "lnv2",
            &wire::LnSendDetailsWire::from(&details),
            Arc::new(LnSendDriver) as Arc<dyn Driver<LnSendState>>,
        )
        .await
}

fn select_error(err: SelectGatewayError) -> Error {
    match err {
        SelectGatewayError::FailedToRequestGateways(cause) => unreachable(cause),
        SelectGatewayError::NoGatewaysAvailable
        | SelectGatewayError::GatewaysUnresponsive
        | SelectGatewayError::NoGatewayAcceptsReceives => gateway_unavailable(err.fmt_compact()),
    }
}

/// A gateway that could not be connected to, for a send or a receive.
// `SendPaymentError` and `ReceiveError` both carry the reason as a plain field of
// `FailedToConnectToGateway` rather than as its `source()`, so rendering the error's chain would
// leave it out.
fn connect_error(cause: &str) -> Error {
    gateway_unavailable(format!("could not connect to the gateway: {cause}"))
}

/// What a refused lnv2 send is reported as.
///
/// `available` is the balance read after the refusal, for the one refusal that reports it.
fn send_error(
    err: SendPaymentError,
    quote: &LnQuoteInner,
    expected: Network,
    available: Option<Amount>,
) -> Error {
    match err {
        SendPaymentError::InvoiceMissingAmount => Error::new(
            ErrorCode::AmountlessInvoice,
            "this invoice names no amount and cannot be paid through fedimint",
        ),
        SendPaymentError::InvoiceExpired => quote_expired(quote.expires_at, false),
        SendPaymentError::DuplicatePaymentAttempt(_) => quote_expired(quote.expires_at, true),
        SendPaymentError::SelectGateway(inner) => select_error(inner),
        SendPaymentError::FailedToConnectToGateway(cause) => connect_error(&cause),
        SendPaymentError::FederationNotSupported
        | SendPaymentError::GatewayFeeExceedsLimit
        | SendPaymentError::GatewayExpirationExceedsLimit => gateway_unavailable(err.fmt_compact()),
        SendPaymentError::FailedToRequestBlockCount(cause) => unreachable(cause),
        // mintv2 reports what the funding transaction still needed and the balance it held
        // (`fedimint-mintv2-client/src/lib.rs:518-527`), not what the payment was quoted at.
        // The figures are the quoted total and the balance read after the refusal instead,
        // the pair a refused v1 send reports (see `fee_quote_refusal`).
        SendPaymentError::InsufficientFunds(_) => short_of(quote.plan.total, available),
        SendPaymentError::FailedToFundPayment(cause) => {
            internal(format!("the payment could not be funded: {cause}"))
        }
        // Reachable on a testnet4 federation: lnv2 compares the invoice's currency to the
        // configured network strictly (`self.cfg.network != invoice.currency().into()`,
        // fedimint-lnv2-client/src/lib.rs:640), but BOLT11 spells testnet3 and testnet4
        // the same way (`tb`), so a `tb` invoice this SDK's own `check_network` accepts is
        // still refused by the module. Both generations are affected, not lnv2 alone: v1
        // converts the configured network through lightning-invoice's
        // `From<bitcoin::Network> for Currency` (lightning-invoice-0.34.1/src/lib.rs:453-465),
        // which has no `Testnet4` arm either. Tracked upstream as fedimint/fedimint#9100; the
        // SDK reports this with the same detail `check_network` would have produced, rather
        // than trying to work around it.
        SendPaymentError::WrongCurrency { .. } => network_refusal(quote, expected),
    }
}

/// Issues an lnv2 invoice through the gateway the module selects, with both the gateway's and
/// the federation's receive-side fees taken out of what will land.
pub(super) async fn receive(
    federation: &Arc<FederationInner>,
    client: &Client,
    module: &LightningClientModule,
    amount: Amount,
    description: &str,
) -> Result<LnReceive> {
    let gateways = module
        .list_gateways(None)
        .await
        .map_err(|err| unreachable(err.fmt_compact()))?;
    let (gateway, routing) = receive_gateway(gateways, |gateway| async move {
        module.routing_info(&gateway).await.ok().flatten()
    })
    .await
    .map_err(select_error)?;
    let mut receive_fee = routing.receive_fee;
    let (mut fee, mut net_credit) = receive_terms(client, module, amount, receive_fee).await?;
    let created_at = now();
    let mut retried = false;
    let (invoice, id) = loop {
        // Carried inside upstream's own metadata so a record rebuilt from the log after a crash
        // between upstream's commit and the SDK's write (`federation.create_operation` below)
        // has the exact quoted terms, not just the gateway's share of the fee the log entry
        // gives on its own. The invoice is not known until the call returns, so the copy
        // carries a placeholder for it and `expires_at`; the backfiller takes both from
        // upstream's own meta instead.
        let copy = custom_meta(&wire::LnReceiveDetailsWire {
            invoice: String::new(),
            description: description.to_owned(),
            requested_amount_msats: amount.msats(),
            invoice_amount_msats: amount.msats(),
            fee_msats: fee.msats(),
            net_credit_msats: net_credit.msats(),
            gateway_id: Some(GatewayId::from_upstream(routing.module_public_key).to_string()),
            expires_at: 0,
            created_at: created_at.epoch_millis(),
            reclaim_operation_id: None,
        })?;
        match module
            .receive_with_terms(
                to_upstream(amount),
                INVOICE_EXPIRY_SECS,
                Bolt11InvoiceDescription::Direct(description.to_owned()),
                gateway.clone(),
                receive_fee,
                copy,
            )
            .await
        {
            Ok(issued) => break issued,
            Err(ReceiveWithTermsError::Receive(inner)) => return Err(receive_error(inner)),
            // One read apart, a changed fee is the gateway moving under us, so one retry at the
            // fresh fee is fair; a second refusal means the gateway is not usable right now.
            Err(ReceiveWithTermsError::TermsChanged { receive_fee: fresh }) if !retried => {
                retried = true;
                receive_fee = fresh;
                (fee, net_credit) = receive_terms(client, module, amount, receive_fee).await?;
            }
            Err(ReceiveWithTermsError::TermsChanged { .. }) => {
                return Err(gateway_unavailable(
                    "the gateway's receive fee keeps changing",
                ));
            }
            // `ReceiveWithTermsError` is `#[non_exhaustive]`; a variant added upstream after
            // this was written carries no case this SDK can act on, so it is reported as
            // unexpected rather than silently folded into an arm above.
            Err(other) => return Err(internal(other.fmt_compact())),
        }
    };
    let invoice = Bolt11Invoice::from_upstream(invoice);
    let details = LnReceiveDetails {
        invoice: invoice.clone(),
        description: description.to_owned(),
        requested_amount: amount,
        invoice_amount: amount,
        fee,
        net_credit,
        gateway_id: Some(GatewayId::from_upstream(routing.module_public_key)),
        expires_at: invoice.expires_at(),
        created_at,
    };
    let operation = federation
        .create_operation(
            id,
            kinds::LN_RECEIVE,
            "lnv2",
            &wire::LnReceiveDetailsWire::from(&details),
            Arc::new(LnReceiveDriver) as Arc<dyn Driver<LnReceiveState>>,
        )
        .await?;
    Ok(LnReceive { invoice, operation })
}

/// The receive-side fee and what lands from an lnv2 receive of `amount` at `receive_fee`: the
/// gateway's share plus the federation's claim fee, quoted by the module for the contract the
/// gateway would fund. Shared by the first attempt and the one retry after the gateway's fee
/// moved.
async fn receive_terms(
    client: &Client,
    module: &LightningClientModule,
    amount: Amount,
    receive_fee: PaymentFee,
) -> Result<(Amount, Amount)> {
    let (contract_amount, gateway_fee) = receive_contract_and_gateway_fee(amount, receive_fee)?;
    // `receive_fee_quote` (`fedimint-lnv2-client/src/lib.rs:1199`) quotes the contract as the
    // input, the module's own claim fee as the input fee, and no outputs, so the mint is only
    // ever asked to fund a shortfall when the claim fee exceeds the contract: an amount problem,
    // not a balance one.
    let quote = match module.receive_fee_quote(to_upstream(contract_amount)).await {
        Ok(quote) => quote,
        Err(err) => {
            return Err(fee_quote_failure(
                client,
                &err,
                Shortfall::Amount,
                contract_amount,
                "could not quote the claim fee",
            )
            .await);
        }
    };
    let fee = add(gateway_fee, from_upstream(quote.total().get_bitcoin()))?;
    // Reached when the quote itself succeeded because the mint fronted the claim-fee shortfall
    // (the wallet was funded), so the net credit going negative here is the same amount problem
    // seen from the other side.
    let net_credit = amount.checked_sub(fee).ok_or_else(amount_too_small)?;
    Ok((fee, net_credit))
}

/// The first of `gateways` that answers `routing_info` and accepts incoming payments for this
/// federation, with the routing info it answered.
///
/// A gateway that does not answer, or does not serve this federation, yields `None` from
/// `routing_info` and is skipped, as is one that answers with receives turned off.
// `LightningClientModule::select_gateway` returns the first gateway that answers whether or not it
// accepts receives, and `receive_with_terms` then refuses one that does not, even when another
// registered gateway would have issued the invoice. The module's own receive-aware selection
// (`select_receive_gateway`, `fedimint-lnv2-client/src/lib.rs:1054-1082`) is private, so this
// makes the same pass and reports the same refusals. Tracked upstream as
// fedimint/fedimint#9299.
async fn receive_gateway<F, Fut>(
    gateways: Vec<SafeUrl>,
    routing_info: F,
) -> core::result::Result<(SafeUrl, RoutingInfo), SelectGatewayError>
where
    F: Fn(SafeUrl) -> Fut,
    Fut: Future<Output = Option<RoutingInfo>>,
{
    if gateways.is_empty() {
        return Err(SelectGatewayError::NoGatewaysAvailable);
    }
    let mut any_answered = false;
    for gateway in gateways {
        let Some(routing) = routing_info(gateway.clone()).await else {
            continue;
        };
        if routing.receive_enabled {
            return Ok((gateway, routing));
        }
        any_answered = true;
    }
    Err(if any_answered {
        SelectGatewayError::NoGatewayAcceptsReceives
    } else {
        SelectGatewayError::GatewaysUnresponsive
    })
}

/// The contract a send funds is the invoice amount plus the gateway's fee
/// (`fedimint-lnv2-client/src/lib.rs:717`), and the gateway's share of it.
///
/// `send_fee` is the gateway's own claim, so it is refused above `SEND_FEE_LIMIT` before
/// anything is priced. The module refuses it too, but only when funding
/// (`fedimint-lnv2-client/src/lib.rs:701`); a quote reaches `send_fee_quote` first, whose dry
/// run adds the federation's fee to the contract under an `expect`
/// (`fedimint-client/src/client.rs:934-938`). An unbounded fee saturates the contract at
/// `u64::MAX` msat there, and that `expect` aborts the process. Within the limit it cannot: a
/// BOLT11 amount is at most `u64::MAX / 10` msat, so the contract plus the federation's fee
/// stays well below `u64::MAX`.
fn send_contract_and_gateway_fee(amount: Amount, send_fee: PaymentFee) -> Result<(Amount, Amount)> {
    if !send_fee.is_within(&PaymentFee::SEND_FEE_LIMIT) {
        return Err(gateway_unavailable(
            SendPaymentError::GatewayFeeExceedsLimit.fmt_compact(),
        ));
    }
    let contract_amount = from_upstream(send_fee.add_to(amount.msats()));
    let gateway_fee = contract_amount.checked_sub(amount).ok_or_else(|| {
        internal("the gateway's fee schedule produced a contract below the amount")
    })?;
    Ok((contract_amount, gateway_fee))
}

/// The contract amount and gateway fee an lnv2 receive of `amount` would use at `receive_fee`.
/// The contract the gateway funds is the invoice amount less its fee
/// (`fedimint-lnv2-client/src/lib.rs:1115`); the federation's own claim fee comes off that
/// contract separately, once the module quotes it for the returned `contract_amount`. Pure in
/// `receive_fee` so a retry after the gateway's fee changed shares this step with the first
/// attempt instead of duplicating it.
fn receive_contract_and_gateway_fee(
    amount: Amount,
    receive_fee: PaymentFee,
) -> Result<(Amount, Amount)> {
    let contract_amount = from_upstream(receive_fee.subtract_from(amount.msats()));
    let gateway_fee = amount.checked_sub(contract_amount).ok_or_else(|| {
        internal("the gateway's fee schedule produced a contract above the amount")
    })?;
    Ok((contract_amount, gateway_fee))
}

fn receive_error(err: ReceiveError) -> Error {
    match err {
        ReceiveError::SelectGateway(inner) => select_error(inner),
        ReceiveError::FailedToConnectToGateway(cause) => connect_error(&cause),
        ReceiveError::FederationNotSupported
        | ReceiveError::ReceiveDisabled
        | ReceiveError::GatewayFeeExceedsLimit
        | ReceiveError::InvalidInvoice
        | ReceiveError::IncorrectInvoiceAmount => gateway_unavailable(err.fmt_compact()),
        ReceiveError::AmountTooSmall => amount_too_small(),
        // The expiry is this facade's own constant, well under the module's cap.
        ReceiveError::InvoiceExpiryTooLong => internal(err.fmt_compact()),
    }
}

/// Rebuilds a record from an lnv2 log entry: exact for an operation this SDK created, whose
/// custom metadata carries the quoted terms verbatim; an estimate — the contract's own amount
/// only, a send's total a floor and a receive's fee the gateway's share only — for an entry the
/// log holds that this SDK did not create.
pub(super) fn backfill(meta: &serde_json::Value, created_at: u64) -> Option<Backfilled> {
    let meta: LightningOperationMeta = serde_json::from_value(meta.clone()).ok()?;
    let created_at = Timestamp::from_epoch_millis(created_at);
    match meta {
        LightningOperationMeta::Send(SendOperationMeta {
            contract,
            invoice: LightningInvoice::Bolt11(invoice),
            custom_meta,
            ..
        }) => {
            let invoice = Bolt11Invoice::from_upstream(invoice);
            let invoice_amount = invoice.amount()?;
            // Trusted only when it names this exact invoice: an entry created by something
            // other than this SDK could carry anything under the same metadata key. A copy that
            // passes that check but whose route does not parse (a gateway id from a build this
            // one cannot read) is no more trustworthy than no copy at all, so it falls back to
            // the same upstream-derived estimate as a missing copy.
            let copy = from_custom_meta::<wire::LnSendDetailsWire>(&custom_meta)
                .filter(|copy| copy.invoice == invoice.to_string())
                .and_then(|copy| {
                    Some((
                        Amount::from_msats(copy.fee_msats),
                        Amount::from_msats(copy.total_msats),
                        LightningRoute::try_from(copy.route).ok()?,
                    ))
                });
            let (fee, total, route) = match copy {
                Some(values) => values,
                None => {
                    let total = from_upstream(contract.amount);
                    let fee = total.checked_sub(invoice_amount)?;
                    let route = LightningRoute::Gateway {
                        gateway_id: GatewayId::from_upstream(contract.claim_pk),
                    };
                    (fee, total, route)
                }
            };
            let details = crate::LnSendDetails {
                invoice,
                invoice_amount,
                fee,
                total,
                route,
                created_at,
            };
            Some(Backfilled {
                kind: kinds::LN_SEND,
                details: serde_json::to_string(&wire::LnSendDetailsWire::from(&details)).ok()?,
                phase: None,
                final_state: None,
            })
        }
        LightningOperationMeta::Receive(meta) => {
            let LightningInvoice::Bolt11(invoice) = meta.invoice;
            let invoice = Bolt11Invoice::from_upstream(invoice);
            let amount = invoice.amount()?;
            let copy = from_custom_meta::<wire::LnReceiveDetailsWire>(&meta.custom_meta);
            let (description, requested_amount, fee, net_credit, created_at) = match &copy {
                Some(copy) => (
                    copy.description.clone(),
                    Amount::from_msats(copy.requested_amount_msats),
                    Amount::from_msats(copy.fee_msats),
                    Amount::from_msats(copy.net_credit_msats),
                    Timestamp::from_epoch_millis(copy.created_at),
                ),
                None => {
                    let net_credit = from_upstream(meta.contract.commitment.amount);
                    let fee = amount.checked_sub(net_credit)?;
                    (invoice.description(), amount, fee, net_credit, created_at)
                }
            };
            let details = LnReceiveDetails {
                invoice: invoice.clone(),
                description,
                requested_amount,
                invoice_amount: amount,
                fee,
                net_credit,
                gateway_id: Some(GatewayId::from_upstream(meta.contract.commitment.refund_pk)),
                expires_at: invoice.expires_at(),
                created_at,
            };
            Some(Backfilled {
                kind: kinds::LN_RECEIVE,
                details: serde_json::to_string(&wire::LnReceiveDetailsWire::from(&details)).ok()?,
                phase: None,
                final_state: None,
            })
        }
        // An lnurl receive is not an operation this SDK creates.
        LightningOperationMeta::LnurlReceive(_) => None,
    }
}

#[cfg(test)]
mod tests;
