package org.fedimint.demo.ui.payments

import android.util.Log
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.fedimint.demo.ui.common.attempt
import org.fedimint.demo.ui.common.userMessage
import org.fedimint.demo.wallet.History
import org.fedimint.demo.wallet.NotStarted
import org.fedimint.sdk.ActivityPage
import org.fedimint.sdk.Cursor
import org.fedimint.sdk.ErrorCode
import org.fedimint.sdk.FederationId
import org.fedimint.sdk.OperationId
import org.fedimint.sdk.OperationKind
import org.fedimint.sdk.Timestamp
import org.fedimint.sdk.Exception as SdkException

/**
 * What every send and receive screen shares: one [UiState] that moves through
 *
 *     input → (quote → review) → execute → follow the operation
 *
 * Subclasses supply the SDK calls; this class runs them one at a time, turns
 * failures into messages, follows the operation's states, and releases every
 * SDK handle it was given when the screen goes away.
 *
 * Two rules keep money from moving twice (see android/app/SECURITY.md):
 *
 * - An operation is recorded ([UiState.operationId]) the moment the SDK call
 *   that creates it returns, not when its first state update arrives. From
 *   then on the inputs stay locked, whatever happens to the observation.
 * - A quote is single use and the SDK consumes it even on a failed send, so a
 *   failed [send] drops the review: the next tap fetches a fresh quote for
 *   the same inputs instead of resubmitting a spent one. That next tap exists
 *   only if the SDK refused before it submitted anything
 *   ([refusedBeforeSending]). Any other failure may have come after the money
 *   left, so the screen stays locked and looks for the payment instead.
 *
 * The operation id (not secret) is also kept in [savedState], because Android
 * can kill the process in the background and later restore the screen, inputs
 * and all, with a new ViewModel. That ViewModel starts locked on the restored
 * operation ([UiState.restored]) and points to it in Activity; it can't turn a
 * submitted payment back into a draft. Screens that create nothing (recovery,
 * operation detail) pass no handle.
 *
 * Saved state is captured when the screen stops, and a write made while it is
 * stopped waits for the next stop. So a send that completes in the background
 * would be missing from a snapshot taken mid-call. Before calling the SDK,
 * the attempt is therefore recorded (while the screen is still in front, so
 * the snapshot has it). A [send] also records its
 * terms: what is being paid, in the form the SDK stores with the operation (the
 * invoice, or the address and amount), since the SDK gives an app no id for a
 * send until it returns. A screen restored with that record but no operation
 * id stays locked and asks [reconcile], which searches the SDK's persistent
 * history ([findSubmission]) for exactly one operation created since then on
 * the same terms, and locks the screen on it.
 *
 * Finding none doesn't prove a send didn't happen: the SDK registers an
 * operation just after its module commits the money, and one it couldn't
 * register shows up only once the federation is opened again. So for a send,
 * no match and several matches both read as unclear: the screen stays locked,
 * says so, and can check again. Only receives, where trying again can't cost
 * anything, unlock.
 */
abstract class PaymentViewModel(
    private val savedState: SavedStateHandle? = null,
    private val reconcile: (suspend (Submission) -> Reconciled)? = null,
    private val now: () -> Long = System::currentTimeMillis,
) : ViewModel() {
    /**
     * A quote the user must approve before anything is sent. [amount] is the
     * headline figure (whole sats, no unit), shown large above the rows.
     */
    data class Review(
        val rows: List<Pair<String, String>>,
        val total: String,
        val expiresAtMillis: Long?,
        val amount: String? = null,
    )

    /**
     * A state the operation was seen in, and when this screen saw it. Only
     * what was observed live: the SDK doesn't record when each state began, so
     * a screen opened later starts from the state current then.
     */
    data class Step(val progress: OpProgress, val atMillis: Long)

    /** Something to hand to the other party: an invoice, an address, notes. */
    data class Output(val label: String, val text: String, val qr: String? = text)

    data class UiState(
        val working: Boolean = false,
        /**
         * The running step is a submission ([send], [receive]): an SDK call that may
         * create an operation. Leaving the screen would cancel it mid-call, so
         * screens hold Back while this is set (and only then: a quote or an
         * address that hangs mustn't trap the user).
         */
        val submitting: Boolean = false,
        val error: String? = null,
        val review: Review? = null,
        val output: Output? = null,
        val progress: OpProgress? = null,
        /** The approved quote, kept once it is sent, so the screen can still say what was paid. */
        val sent: Review? = null,
        /** The states [progress] has gone through while this screen followed it, oldest first. */
        val steps: List<Step> = emptyList(),
        /** The operation this screen created, set as soon as the SDK returned it. */
        val operationId: OperationId? = null,
        /** Following the operation's updates failed. The operation itself is unaffected. */
        val followFailed: Boolean = false,
        /** The operation came from saved state after the process was recreated; nothing follows it here. */
        val restored: Boolean = false,
        /**
         * Restored mid-submission, or a send failed without the SDK ruling out
         * that it went through ([sendFailed]): being checked against the SDK's
         * history. The screen stays locked until it knows.
         */
        val checkingSubmission: Boolean = false,
        /** That check failed (e.g. the federation isn't open); it can be retried. */
        val submissionCheckFailed: Boolean = false,
        /** The app closed during a receive and the check found no sign of it: it can simply be done again. */
        val notSubmitted: Boolean = false,
        /** The check couldn't single out this attempt in the history: locked, and the user checks Activity. */
        val submissionUnclear: Boolean = false,
        /** The send call itself failed part-way, rather than the app closing during it. */
        val sendFailed: Boolean = false,
    ) {
        /** Once an operation exists, the inputs are locked: this screen is now following it. */
        val started: Boolean
            get() = operationId != null || progress != null || output != null || checkingSubmission || submissionUnclear

        /** The operation exists but this screen can't show its state: point to it instead. */
        val needsActivityLink: Boolean get() = operationId != null && (progress == null || followFailed)
    }

    protected val mutableState = MutableStateFlow(
        when {
            savedState?.get<String>(KEY_OPERATION) != null ->
                UiState(operationId = savedState.get<String>(KEY_OPERATION), restored = true)
            savedState?.get<Long>(KEY_SUBMITTING) != null -> UiState(checkingSubmission = true)
            else -> UiState()
        },
    )
    val state = mutableState.asStateFlow()

    init {
        if (mutableState.value.checkingSubmission) checkSubmission()
    }

    /**
     * Finds out from the SDK's history whether the operation was created.
     * Until then the screen stays locked; a failed check keeps it locked and
     * can be retried, and so can an unclear one.
     */
    fun checkSubmission() {
        mutableState.update { it.copy(error = null) }
        searchHistory()
    }

    private fun searchHistory() {
        val since = savedState?.get<Long>(KEY_SUBMITTING) ?: return
        val submission = Submission(since, savedState.get<String>(KEY_TERMS))
        mutableState.update {
            it.copy(checkingSubmission = true, submissionCheckFailed = false, submissionUnclear = false)
        }
        viewModelScope.launch {
            attempt { reconcile?.invoke(submission) ?: Reconciled.Unclear }
                .onSuccess { result ->
                    when {
                        result is Reconciled.Found -> {
                            submitted(result.id)
                            mutableState.update { it.copy(checkingSubmission = false, operationId = result.id, restored = true) }
                        }
                        result == Reconciled.NoMatch && !submission.isSend -> {
                            clearSubmission()
                            mutableState.update { it.copy(checkingSubmission = false, notSubmitted = true) }
                        }
                        // The record stays, so a later restore is locked too.
                        else -> mutableState.update { it.copy(checkingSubmission = false, submissionUnclear = true) }
                    }
                }
                .onFailure { e ->
                    Log.w(TAG, "checking a submission failed: ${describe(e)}", e)
                    mutableState.update { it.copy(submissionCheckFailed = true, error = userMessage(e)) }
                }
        }
    }

    /** The operation exists: its id replaces the record of the attempt. */
    private fun submitted(id: OperationId) {
        savedState?.set(KEY_OPERATION, id)
        clearSubmission()
    }

    private fun clearSubmission() {
        savedState?.remove<Long>(KEY_SUBMITTING)
        savedState?.remove<String>(KEY_TERMS)
    }

    private val handles = mutableListOf<AutoCloseable>()

    /** Registers an SDK handle to be closed with this ViewModel. */
    protected fun <T : AutoCloseable> T.owned(): T = also { synchronized(handles) { handles += it } }

    /**
     * The slot for a send's quote, which is single use: the SDK consumes it
     * even on a failed send (SECURITY.md, rule 7). [hold] keeps a new one and
     * closes the one it replaces; [drop] discards it when the input changes;
     * [take] hands it to the send and empties the slot, so nothing can submit
     * it twice.
     */
    protected inner class SingleUseQuote<Q : AutoCloseable> {
        private var held: Q? = null

        fun hold(quote: Q): Q {
            val owned = quote.owned()
            release(held)
            held = owned
            return owned
        }

        fun drop() {
            release(held)
            held = null
        }

        fun take(): Q = (held ?: throw NotStarted("That quote was already used. Review it again.")).also { held = null }
    }

    /**
     * Closes a handle this screen no longer needs (a replaced quote, notes
     * parsed again) now, rather than when the screen goes. Notes are a bearer
     * instrument, so their native copies shouldn't pile up.
     */
    protected fun release(handle: AutoCloseable?) {
        if (handle == null) return
        synchronized(handles) { handles.remove(handle) }
        runCatching { handle.close() }
    }

    /**
     * Runs one step, unless one is already running. Failures land in
     * [UiState.error], and [onFailure] can then adjust the state.
     */
    protected fun step(onFailure: (Throwable) -> Unit = {}, block: suspend () -> Unit) {
        if (mutableState.value.working) return
        mutableState.update { it.copy(working = true, error = null) }
        viewModelScope.launch {
            val error = attempt { block() }.exceptionOrNull()
            if (error != null) {
                // The screen shows a message chosen by error code; the SDK's own reason goes to the log.
                Log.w(TAG, "payment step failed: ${describe(error)}", error)
            }
            mutableState.update { it.copy(working = false, submitting = false, error = error?.let(::userMessage)) }
            if (error != null) onFailure(error)
        }
    }

    /**
     * Pays: [create] makes the SDK call and returns the new operation's id,
     * after starting to follow it. [terms] says what is being paid, as
     * [History.terms] reads it back from an operation.
     *
     * A failed send has consumed its quote either way, so the review goes. It
     * can be tried again only if the SDK refused before submitting. Otherwise
     * the money may have moved, so the record of the attempt stays, the screen
     * stays locked, and the history is searched for the payment.
     */
    protected fun send(terms: String, create: suspend () -> OperationId) = submit(
        terms,
        onFailure = { e ->
            if (refusedBeforeSending(e)) {
                clearSubmission()
                mutableState.update { it.copy(review = null) }
            } else {
                mutableState.update { it.copy(review = null, sendFailed = true, submissionUnclear = true) }
                searchHistory() // not checkSubmission: the error stays on screen, saying why
            }
        },
        create,
    )

    /**
     * Creates an invoice or redeems notes. Nothing leaves the wallet, so a
     * failed one can always be tried again: another invoice costs nothing, and
     * the SDK refuses notes it has already redeemed.
     */
    protected fun receive(create: suspend () -> OperationId) = submit(
        terms = null,
        onFailure = {
            clearSubmission()
            mutableState.update { it.copy(review = null) }
        },
        create,
    )

    /**
     * Creates an operation. The submission is recorded in saved state before
     * the call, while the screen is in front (see the class comment). On
     * success the id replaces that record and locks the screen.
     */
    private fun submit(terms: String?, onFailure: (Throwable) -> Unit, create: suspend () -> OperationId) = step(onFailure) {
        savedState?.set(KEY_SUBMITTING, now())
        savedState?.set(KEY_TERMS, terms)
        mutableState.update { it.copy(notSubmitted = false, submitting = true) }
        val id = create()
        submitted(id)
        mutableState.update { it.copy(review = null, sent = it.review, operationId = id) }
    }

    /**
     * Mirrors an operation's states into [UiState.progress] until it is final,
     * or until the returned job is cancelled.
     * If the updates fail, the operation is still recorded; the screen offers
     * the activity entry rather than anything that could send again.
     */
    protected fun <S> follow(states: Flow<S>, toProgress: (S) -> OpProgress): Job =
        viewModelScope.launch {
            states
                .catch { e ->
                    Log.w(TAG, "following an operation failed: ${describe(e)}", e)
                    mutableState.update { it.copy(followFailed = true, error = userMessage(e)) }
                }
                .collect { s ->
                    val progress = toProgress(s)
                    mutableState.update {
                        val repeated = it.steps.lastOrNull()?.progress?.label == progress.label
                        it.copy(progress = progress, steps = if (repeated) it.steps else it.steps + Step(progress, now()))
                    }
                }
        }

    /** Says why a pasted or scanned code wasn't put in the field. */
    fun rejectInput(message: String) = mutableState.update { it.copy(error = message) }

    /**
     * Drops an unapproved quote, e.g. because the input it was made for
     * changed, or Back on the review. Not while a step runs: during a send
     * the review is what is being paid, and Back must not cut it short (the
     * screen's Back handler then swallows Back until the send returns).
     */
    protected fun clearReview() {
        if (mutableState.value.working) return
        mutableState.update { it.copy(review = null, error = null) }
    }

    override fun onCleared() {
        synchronized(handles) { handles.forEach { runCatching { it.close() } } }
    }

    protected companion object {
        private const val TAG = "Payments"

        /** Saved-state key for the created operation's id. */
        const val KEY_OPERATION = "operation_id"

        /** Saved-state key for when a submission started, until it returns. */
        const val KEY_SUBMITTING = "submitting_since"

        /** Saved-state key for what a send in progress is paying; absent for a receive. */
        const val KEY_TERMS = "submitting_terms"

        /**
         * A [reconcile] that searches [history] for this attempt
         * ([findSubmission] over every page it needs).
         */
        fun reconcileWith(
            history: History,
            federationId: FederationId,
            kind: OperationKind,
        ): suspend (Submission) -> Reconciled = { submission ->
            findSubmission(
                kind,
                submission,
                load = { cursor -> history.page(federationId, cursor) },
                termsOf = { history.terms(federationId, it) },
            )
        }

        fun expiry(ts: Timestamp): Long = ts.toLong()

        private fun describe(e: Throwable): String =
            if (e is SdkException) "[${e.code()}] ${e.reason()}" else e.toString()
    }
}

/**
 * An attempt whose outcome isn't known: when it started and, for a send, what
 * it was paying ([History.terms]). Neither is secret.
 */
data class Submission(val sinceMillis: Long, val terms: String?) {
    val isSend: Boolean get() = terms != null
}

/** What the history says about a [Submission]. */
sealed interface Reconciled {
    /** This attempt's operation. */
    data class Found(val id: OperationId) : Reconciled

    /**
     * No operation matches. Not proof that a send didn't happen (see
     * [PaymentViewModel]), so only a receive may act on it.
     */
    data object NoMatch : Reconciled

    /** Several operations match; don't claim either way. */
    data object Unclear : Reconciled
}

/**
 * Whether this attempt certainly moved nothing. The SDK raises these codes
 * only while checking the quote, the balance and the route, before its module
 * commits a payment, and [NotStarted] is this app's own refusal to call it.
 *
 * That is about this attempt only. QUOTE_EXPIRED is also how the SDK refuses an
 * invoice an earlier attempt already paid or is still paying; the message then
 * says so and points to Activity (`userMessage`).
 *
 * The rest can come after the commit: STORAGE, FEDERATION_CLOSED and INTERNAL
 * are what registering the committed operation fails with, and TIMEOUT and
 * FEDERATION_UNREACHABLE don't say how far the call got. A code added later is
 * treated the same until someone has checked it.
 */
internal fun refusedBeforeSending(e: Throwable): Boolean = when (e) {
    is NotStarted -> true
    is SdkException -> refusedBeforeSending(e.code())
    else -> false
}

internal fun refusedBeforeSending(code: ErrorCode): Boolean = when (code) {
    ErrorCode.INVALID_INPUT,
    ErrorCode.QUOTE_EXPIRED,
    ErrorCode.QUOTE_CHANGED,
    ErrorCode.INSUFFICIENT_BALANCE,
    ErrorCode.GATEWAY_UNAVAILABLE,
    ErrorCode.NETWORK_MISMATCH,
    ErrorCode.AMOUNTLESS_INVOICE,
    ErrorCode.RECOVERING,
    ErrorCode.NOT_SUPPORTED,
    -> true
    else -> false
}

/**
 * Finds the operation [submission], of [kind], created. History is newest
 * first, so pages are read until one reaches back past the attempt's start; a
 * match on any page counts.
 *
 * Activity times are the client's own epoch milliseconds, the clock the start
 * was read from, so the attempt's operation can't predate it. A send must also
 * be on the same terms ([termsOf]): another payment made since isn't this one's
 * receipt. Exactly one match is the attempt.
 */
internal suspend fun findSubmission(
    kind: OperationKind,
    submission: Submission,
    load: suspend (Cursor?) -> ActivityPage,
    termsOf: suspend (OperationId) -> String?,
): Reconciled {
    val matches = mutableListOf<OperationId>()
    var cursor: Cursor? = null
    do {
        val page = load(cursor)
        val (since, before) = page.items.partition { it.time.toLong() >= submission.sinceMillis }
        matches += since.filter { it.kind == kind }
            .map { it.operationId }
            .filter { submission.terms == null || termsOf(it) == submission.terms }
        cursor = page.next
    } while (cursor != null && before.isEmpty())
    return when (matches.size) {
        0 -> Reconciled.NoMatch
        1 -> Reconciled.Found(matches.single())
        else -> Reconciled.Unclear
    }
}
