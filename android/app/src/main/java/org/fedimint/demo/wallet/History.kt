package org.fedimint.demo.wallet

import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.FlowCollector
import kotlinx.coroutines.flow.emitAll
import kotlinx.coroutines.flow.firstOrNull
import kotlinx.coroutines.flow.flow
import org.fedimint.sdk.ActivityPage
import org.fedimint.sdk.ActivityStatus
import org.fedimint.sdk.Address
import org.fedimint.sdk.Amount
import org.fedimint.sdk.AnyOperation
import org.fedimint.sdk.Bolt11Invoice
import org.fedimint.sdk.Cursor
import org.fedimint.sdk.EcashReceiveState
import org.fedimint.sdk.EcashSendState
import org.fedimint.sdk.FederationId
import org.fedimint.sdk.LnReceiveState
import org.fedimint.sdk.LnSendState
import org.fedimint.sdk.OnchainReceiveState
import org.fedimint.sdk.OnchainSendState
import org.fedimint.sdk.OperationId
import org.fedimint.sdk.OperationKind
import org.fedimint.sdk.OperationSupport
import org.fedimint.sdk.RecoveryState
import org.fedimint.sdk.Sats

/**
 * A federation's local activity history, and the operations behind it.
 *
 * History is paged newest first: pass a null cursor for the first page and
 * each page's `next` for the one after; a page with no `next` is the last.
 * The SDK brings in-flight rows up to date before returning a page.
 */
class History(private val session: WalletSession) {

    suspend fun page(id: FederationId, cursor: Cursor? = null, limit: Int = PAGE_SIZE): ActivityPage =
        session.withFederation(id) { it.activity(cursor, limit.toUShort()) }

    /**
     * The operation with this id, untyped, or null if the federation has no
     * such operation (a stale link, say). Check `support()` before narrowing
     * it with `asLnSend()` and the like: an operation written by a newer SDK
     * is still returned, but has no typed handle in this build.
     */
    suspend fun operation(id: FederationId, operationId: OperationId): AnyOperation? =
        session.withFederation(id) { it.operation(operationId) }

    /**
     * What a send paid, as [SendTerms] writes it, to tell whether it is a given
     * attempt's. Null for anything that isn't a send this build can read.
     */
    suspend fun terms(id: FederationId, operationId: OperationId): String? = operation(id, operationId)?.use { op ->
        if (op.support() != OperationSupport.OBSERVABLE) return@use null
        when (op.kind()) {
            OperationKind.LN_SEND -> op.asLnSend()?.use { SendTerms.lightning(it.details().invoice) }
            OperationKind.ONCHAIN_SEND -> op.asOnchainSend()?.use { it.details().run { SendTerms.onchain(address, amount) } }
            OperationKind.ECASH_SEND -> op.asEcashSend()?.use { send ->
                val details = send.details()
                details.notes.close() // a bearer instrument this has no use for
                SendTerms.ecash(details.requestedAmount)
            }
            else -> null
        }
    }

    /**
     * Emits once the operation's status is no longer [shown], the status its
     * row on screen has, or it reaches its final state (see [nextChange]); the
     * SDK pushes each change, so nothing is read in between.
     *
     * An ecash send nobody has asked to reclaim is the exception: it can't
     * change before its reclaim deadline (the receiver redeeming shows only
     * then, on either mint), and following it would cost a read of its record
     * every 5 s on mintv2. So it is let go after its first state, and this
     * emits at the deadline instead, when a reload settles it. A reclaim is
     * asked for on another screen, so Home reloads when it is back in view,
     * and from then on the send is followed.
     *
     * Throws if it can't be followed: missing from this federation, or written
     * by a newer SDK (not `OBSERVABLE`). Closes what it opened before waiting
     * for a deadline, and when collection ends.
     */
    fun changes(id: FederationId, operationId: OperationId, shown: ActivityStatus): Flow<Unit> = flow {
        val any = operation(id, operationId) ?: throw IllegalStateException("This payment isn't in this federation's history.")
        val quietUntil = any.use { op ->
            check(op.support() == OperationSupport.OBSERVABLE) { "This operation can't be followed by this version of the app." }
            val kind = op.kind()
            val reclaimAt = if (kind == OperationKind.ECASH_SEND) op.asEcashSend()?.use { it.details().reclaimAt.toLong() } else null
            val states: Flow<Any> = flow {
                when (kind) {
                    OperationKind.ECASH_SEND -> follow(op.asEcashSend(), { it.updates() }) { it.next() }
                    OperationKind.ECASH_RECEIVE -> follow(op.asEcashReceive(), { it.updates() }) { it.next() }
                    OperationKind.LN_SEND -> follow(op.asLnSend(), { it.updates() }) { it.next() }
                    OperationKind.LN_RECEIVE -> follow(op.asLnReceive(), { it.updates() }) { it.next() }
                    OperationKind.ONCHAIN_SEND -> follow(op.asOnchainSend(), { it.updates() }) { it.next() }
                    OperationKind.ONCHAIN_RECEIVE -> follow(op.asOnchainReceive(), { it.updates() }) { it.next() }
                    OperationKind.RECOVERY -> follow(op.asRecovery(), { it.updates() }) { it.next() }
                    // Not OBSERVABLE, so refused above; listed so a new kind fails this build.
                    OperationKind.UNKNOWN -> error("This operation can't be followed.")
                }
            }
            nextChange(states, shown, ::activityStatus) { state -> quietUntil(state, reclaimAt) }
        }
        if (quietUntil != null) delay(quietUntil - System.currentTimeMillis())
        emit(Unit)
    }

    private suspend fun <O : AutoCloseable, U : AutoCloseable, S : Any> FlowCollector<Any>.follow(
        operation: O?,
        updates: (O) -> U,
        next: suspend (U) -> S?,
    ) = checkNotNull(operation) { "This operation can't be followed." }.use { o ->
        emitAll(Payments.states({ updates(o) }, next))
    }

    companion object {
        const val PAGE_SIZE = 20
    }
}

/**
 * Until when an operation in [state] can't change without the app's own doing:
 * its reclaim deadline [reclaimAt] for an ecash send nobody asked to reclaim,
 * null for everything else, a send being reclaimed included.
 */
internal fun quietUntil(state: Any, reclaimAt: Long?): Long? = reclaimAt.takeIf { state == EcashSendState.CREATED }

/**
 * What a send pays, as one comparable string: written down before the send,
 * and compared with what the SDK stored for an operation. The SDK gives an app
 * no id for a send before it returns, so this is what identifies one whose call
 * never did. Not secret: an ecash send's is its amount, never its notes.
 */
object SendTerms {
    fun lightning(invoice: Bolt11Invoice): String = canonical(PaymentCodes.invoice(invoice))

    fun onchain(address: Address, amount: Sats): String = "${canonical(address.trim())}|$amount"

    fun ecash(amount: Amount): String = amount.toString()

    /** Bech32 may be written all in upper case (QR codes do); the SDK stores it in lower case. Base58 is mixed case. */
    private fun canonical(code: String) = if (code == code.uppercase()) code.lowercase() else code
}

/**
 * Follows [states], an operation's states from the one it is in now, until
 * one's [status] isn't [shown], the status on screen, or they end, which they
 * do once one is final. Returns null then: the row is due a reload.
 *
 * The first state counts too: a row shown as UNKNOWN, because the SDK
 * couldn't read it, that now reads as PENDING has changed even if nothing
 * happens next. A first state that matches [shown] is only the baseline.
 *
 * A state that matches and for which [quietUntil] gives a time still ahead
 * can't change before that time without the app's own doing, so the states
 * are let go at once and that time is returned instead.
 */
internal suspend fun <S : Any> nextChange(
    states: Flow<S>,
    shown: ActivityStatus,
    status: (S) -> ActivityStatus,
    now: () -> Long = System::currentTimeMillis,
    quietUntil: (S) -> Long?,
): Long? {
    var quiet: Long? = null
    states.firstOrNull { state ->
        if (status(state) != shown) return@firstOrNull true
        quiet = quietUntil(state)?.takeIf { it > now() }
        quiet != null
    }
    return quiet
}

/**
 * The status a history row has while its operation is in [state]: the SDK's
 * own table (see [ActivityStatus]), so a followed operation can be compared
 * with its row. Each `when` is exhaustive, so a state added to the SDK fails
 * this build.
 */
internal fun activityStatus(state: Any): ActivityStatus = when (state) {
    is EcashSendState -> when (state) {
        EcashSendState.CREATED, EcashSendState.CANCEL_REQUESTED -> ActivityStatus.PENDING
        EcashSendState.REDEEMED -> ActivityStatus.SUCCESS
        EcashSendState.CANCELED -> ActivityStatus.CANCELED
    }
    is EcashReceiveState -> when (state) {
        EcashReceiveState.Created, EcashReceiveState.Issuing -> ActivityStatus.PENDING
        EcashReceiveState.Done -> ActivityStatus.SUCCESS
        is EcashReceiveState.Failed -> ActivityStatus.FAILED
    }
    is LnSendState -> when (state) {
        LnSendState.Created, LnSendState.Funded -> ActivityStatus.PENDING
        is LnSendState.Success -> ActivityStatus.SUCCESS
        LnSendState.Refunded -> ActivityStatus.REFUNDED
        is LnSendState.Failed -> ActivityStatus.FAILED
    }
    is LnReceiveState -> when (state) {
        LnReceiveState.Created, LnReceiveState.WaitingForPayment, LnReceiveState.Funded -> ActivityStatus.PENDING
        LnReceiveState.Claimed -> ActivityStatus.SUCCESS
        is LnReceiveState.Canceled, LnReceiveState.Expired -> ActivityStatus.CANCELED
        LnReceiveState.Failed -> ActivityStatus.FAILED
    }
    is OnchainSendState -> when (state) {
        OnchainSendState.Created -> ActivityStatus.PENDING
        is OnchainSendState.Succeeded -> ActivityStatus.SUCCESS
        is OnchainSendState.Refunded -> ActivityStatus.REFUNDED
        is OnchainSendState.Failed -> ActivityStatus.FAILED
    }
    is OnchainReceiveState -> when (state) {
        is OnchainReceiveState.Confirmed -> ActivityStatus.PENDING
        is OnchainReceiveState.Claimed -> ActivityStatus.SUCCESS
        is OnchainReceiveState.Failed -> ActivityStatus.FAILED
    }
    is RecoveryState -> when (state) {
        is RecoveryState.Running -> ActivityStatus.PENDING
        RecoveryState.Done -> ActivityStatus.SUCCESS
        is RecoveryState.Failed -> ActivityStatus.FAILED
    }
    else -> ActivityStatus.UNKNOWN
}
