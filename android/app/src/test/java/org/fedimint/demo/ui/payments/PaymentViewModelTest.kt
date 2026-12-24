package org.fedimint.demo.ui.payments

import androidx.lifecycle.SavedStateHandle
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.resetMain
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.test.setMain
import org.fedimint.demo.wallet.NotStarted
import org.fedimint.demo.wallet.SendTerms
import org.fedimint.sdk.ActivityItem
import org.fedimint.sdk.ActivityPage
import org.fedimint.sdk.ActivityStatus
import org.fedimint.sdk.Cursor
import org.fedimint.sdk.ErrorCode
import org.fedimint.sdk.Direction
import org.fedimint.sdk.OperationKind
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test

/**
 * The two rules that keep money from moving twice (PaymentViewModel, SECURITY.md
 * rule 7): an operation is recorded as soon as it exists, whatever its
 * observation does; and a failed send drops the quote it consumed.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class PaymentViewModelTest {
    private val dispatcher = StandardTestDispatcher()

    @Before fun setUp() = Dispatchers.setMain(dispatcher)

    @After fun tearDown() = Dispatchers.resetMain()

    /** Exposes the base class's protected steps with fake SDK calls. */
    private class Vm(
        savedState: SavedStateHandle = SavedStateHandle(),
        reconcile: (suspend (Submission) -> Reconciled)? = null,
    ) : PaymentViewModel(savedState, reconcile, now = { 1_000L }) {
        var sends = 0

        fun quoted() = mutableState.update { it.copy(review = Review(emptyList(), "100 sats", null, amount = "100")) }

        /** What Back on the review does. */
        fun back() = clearReview()

        fun send(states: Flow<String>, id: String, before: suspend () -> Unit = {}) = send(TERMS) {
            before()
            sends++
            follow(states) { OpProgress(it) }
            id
        }

        fun failSend(error: Exception) = send(TERMS) {
            sends++
            throw error
        }

        fun failReceive(error: Exception) = receive { throw error }

        companion object {
            const val KEY = KEY_OPERATION
            const val SUBMITTING = KEY_SUBMITTING
            const val TERMS_KEY = KEY_TERMS
            const val TERMS = "tb1qaddress|1000"
        }
    }

    private fun test(block: suspend TestScope.(Vm) -> Unit) = runTest(dispatcher) { block(Vm()) }

    @Test fun `a sent operation locks the screen before its first update arrives`() = test { vm ->
        vm.quoted()
        vm.send(flow { awaitCancellation() }, id = "op-1")
        advanceUntilIdle()

        val s = vm.state.value
        assertEquals("op-1", s.operationId)
        assertTrue("inputs stay locked", s.started)
        assertNull("no review to approve again", s.review)
        assertNull(s.progress)
        assertTrue("points to the existing operation", s.needsActivityLink)
        assertFalse(s.working)
    }

    @Test fun `a failed observation keeps the operation and never reopens sending`() = test { vm ->
        vm.quoted()
        vm.send(flow { throw IllegalStateException("updates broke") }, id = "op-1")
        advanceUntilIdle()

        val s = vm.state.value
        assertEquals("op-1", s.operationId)
        assertTrue(s.followFailed)
        assertTrue(s.started)
        assertNull(s.review)
        assertTrue(s.needsActivityLink)
        assertEquals(1, vm.sends)
    }

    @Test fun `a failed send drops the consumed review`() = test { vm ->
        vm.quoted()
        vm.failSend(NotStarted("That quote expired. Get a new one."))
        advanceUntilIdle()

        val s = vm.state.value
        assertNull("the spent quote's review is gone, so Review fetches a new one", s.review)
        assertNull(s.operationId)
        assertFalse("inputs unlock for a fresh quote", s.started)
        assertEquals("That quote expired. Get a new one.", s.error)
    }

    @Test fun `failure then a fresh quote then success, without editing anything`() = test { vm ->
        vm.quoted()
        vm.failSend(NotStarted("Not enough balance for that."))
        advanceUntilIdle()

        vm.quoted() // what tapping Review again does: a new quote for the same inputs
        vm.send(flow { emit("Paid") }, id = "op-2")
        advanceUntilIdle()

        val s = vm.state.value
        assertEquals("op-2", s.operationId)
        assertEquals("Paid", s.progress?.label)
        assertNull(s.error)
        assertEquals(2, vm.sends)
    }

    @Test fun `Back during a send keeps the review being paid`() = test { vm ->
        val sdkReturns = CompletableDeferred<Unit>()
        vm.quoted()
        vm.send(flow { awaitCancellation() }, id = "op-1", before = { sdkReturns.await() })
        advanceUntilIdle()

        vm.back()
        assertNotNull("still on screen while it is being paid", vm.state.value.review)

        sdkReturns.complete(Unit)
        advanceUntilIdle()
        assertEquals("op-1", vm.state.value.operationId)
        assertEquals("You sent shows the amount", "100", vm.state.value.sent?.amount)
    }

    @Test fun `Back on an idle review drops it`() = test { vm ->
        vm.quoted()
        vm.back()
        assertNull(vm.state.value.review)
    }

    @Test fun `a second tap while sending does not send again`() = test { vm ->
        vm.quoted()
        vm.send(flow { emit("Paid") }, id = "op-1", before = { delay(1_000) })
        vm.send(flow { emit("Paid") }, id = "op-2")
        advanceUntilIdle()

        assertEquals(1, vm.sends)
        assertEquals("op-1", vm.state.value.operationId)
        assertNotNull(vm.state.value.progress)
    }

    @Test fun `a submitted operation survives process recreation, locked`() = test { _ ->
        val saved = SavedStateHandle()
        val before = Vm(saved)
        before.quoted()
        before.send(flow { awaitCancellation() }, id = "op-1")
        advanceUntilIdle()

        // Android kills the process and later restores the screen: a new ViewModel,
        // built only from what was saved. The route and the inputs come back too.
        val after = Vm(SavedStateHandle(mapOf(Vm.KEY to saved.get<String>(Vm.KEY))))

        val s = after.state.value
        assertEquals("op-1", s.operationId)
        assertTrue("inputs stay locked", s.started)
        assertTrue(s.restored)
        assertNull("no review, so no Send for the same payment", s.review)
        assertTrue("points to the existing operation", s.needsActivityLink)
        assertEquals(0, after.sends)
    }

    @Test fun `a screen that submitted nothing restores as an editable draft`() = test { _ ->
        val s = Vm(SavedStateHandle()).state.value
        assertNull(s.operationId)
        assertFalse(s.started)
        assertFalse(s.restored)
    }

    @Test fun `a failed send saves nothing to restore`() = test { _ ->
        val saved = SavedStateHandle()
        val vm = Vm(saved)
        vm.quoted()
        vm.failSend(NotStarted("Not enough balance for that."))
        advanceUntilIdle()
        assertNull(saved.get<String>(Vm.KEY))
        assertNull("no submission left in progress", saved.get<Long>(Vm.SUBMITTING))
    }

    /** What Android keeps when the screen stops: the handle's contents at that moment. */
    private fun SavedStateHandle.snapshot() = SavedStateHandle(keys().associateWith { get<Any?>(it) })

    @Test fun `state saved while the send is still running restores locked on the operation`() = test { _ ->
        val saved = SavedStateHandle()
        val sending = Vm(saved)
        val sdkReturns = CompletableDeferred<Unit>()
        sending.quoted()
        sending.send(flow { awaitCancellation() }, id = "op-1", before = { sdkReturns.await() })
        advanceUntilIdle()

        // The app goes to the background mid-call and Android saves the screen now...
        val snapshot = saved.snapshot()
        // ...then the send completes in the background, too late for that snapshot.
        sdkReturns.complete(Unit)
        advanceUntilIdle()
        assertNull("the snapshot predates the operation id", snapshot.get<String>(Vm.KEY))

        // The process is killed and the screen restored from the snapshot.
        val restored = Vm(snapshot, reconcile = { if (it == Submission(1_000L, Vm.TERMS)) Reconciled.Found("op-1") else Reconciled.NoMatch })
        assertTrue("locked before the check even returns", restored.state.value.started)
        assertNull(restored.state.value.review)
        advanceUntilIdle()

        val s = restored.state.value
        assertEquals("found in the SDK's history", "op-1", s.operationId)
        assertTrue(s.started)
        assertFalse(s.checkingSubmission)
        assertNull(s.review)
        assertEquals(0, restored.sends)
    }

    private fun midSend() = SavedStateHandle(mapOf(Vm.SUBMITTING to 1_000L, Vm.TERMS_KEY to Vm.TERMS))

    @Test fun `restored mid-send with nothing in history stays locked, since that proves nothing`() = test { _ ->
        val saved = midSend()
        val restored = Vm(saved, reconcile = { Reconciled.NoMatch })
        advanceUntilIdle()

        val s = restored.state.value
        assertTrue(s.started)
        assertTrue(s.submissionUnclear)
        assertFalse(s.notSubmitted)
        assertNotNull("a later restore is locked too", saved.get<Long>(Vm.SUBMITTING))
    }

    @Test fun `a send that failed after it may have gone out stays locked until it is found`() = test { _ ->
        // The module committed the payment; registering the operation then failed. The SDK
        // registers it when the federation is next opened, so it isn't in the history yet.
        var registered = false
        val saved = SavedStateHandle()
        val vm = Vm(saved, reconcile = { if (registered) Reconciled.Found("op-1") else Reconciled.NoMatch })
        vm.quoted()
        vm.failSend(IllegalStateException("storage"))
        advanceUntilIdle()

        val s = vm.state.value
        assertTrue("no second send", s.started)
        assertNull(s.review)
        assertTrue(s.submissionUnclear)
        assertTrue(s.sendFailed)
        assertEquals("the reason stays on screen", "storage", s.error)
        assertEquals("a restore is locked too", Vm.TERMS, saved.get<String>(Vm.TERMS_KEY))

        registered = true
        vm.checkSubmission()
        advanceUntilIdle()
        assertEquals("op-1", vm.state.value.operationId)
        assertTrue(vm.state.value.needsActivityLink)
        assertNull("the attempt is settled", saved.get<Long>(Vm.SUBMITTING))
        assertEquals(1, vm.sends)
    }

    @Test fun `only codes the SDK raises before it submits unlock a send`() {
        val refusals = ErrorCode.entries.filter { refusedBeforeSending(it) }.toSet()
        assertTrue(refusals.containsAll(listOf(ErrorCode.QUOTE_EXPIRED, ErrorCode.QUOTE_CHANGED, ErrorCode.INSUFFICIENT_BALANCE)))
        // What the SDK can fail with after its module committed the payment, or can't place.
        for (code in listOf(ErrorCode.STORAGE, ErrorCode.FEDERATION_CLOSED, ErrorCode.INTERNAL, ErrorCode.TIMEOUT, ErrorCode.FEDERATION_UNREACHABLE)) {
            assertFalse("$code", code in refusals)
        }
    }

    @Test fun `a failed receive can always be tried again`() = test { vm ->
        vm.failReceive(IllegalStateException("storage"))
        advanceUntilIdle()
        assertFalse(vm.state.value.started)
        assertEquals("storage", vm.state.value.error)
    }

    @Test fun `restored mid-receive with nothing in history unlocks`() = test { _ ->
        val restored = Vm(SavedStateHandle(mapOf(Vm.SUBMITTING to 1_000L)), reconcile = { Reconciled.NoMatch })
        advanceUntilIdle()

        val s = restored.state.value
        assertNull(s.operationId)
        assertTrue(s.notSubmitted)
        assertFalse("the draft can be submitted again", s.started)
    }

    @Test fun `a failed check stays locked until a retry finds the operation`() = test { _ ->
        var historyReachable = false
        val restored = Vm(
            SavedStateHandle(mapOf(Vm.SUBMITTING to 1_000L)),
            reconcile = { if (historyReachable) Reconciled.Found("op-1") else throw IllegalStateException("This federation isn't open.") },
        )
        advanceUntilIdle()
        assertTrue(restored.state.value.started)
        assertTrue(restored.state.value.submissionCheckFailed)

        historyReachable = true
        restored.checkSubmission()
        advanceUntilIdle()
        assertEquals("op-1", restored.state.value.operationId)
        assertFalse(restored.state.value.submissionCheckFailed)
    }

    @Test fun `an unclear history keeps the screen locked and claims nothing`() = test { _ ->
        val saved = SavedStateHandle(mapOf(Vm.SUBMITTING to 1_000L))
        val restored = Vm(saved, reconcile = { Reconciled.Unclear })
        advanceUntilIdle()

        val s = restored.state.value
        assertTrue("still locked", s.started)
        assertTrue(s.submissionUnclear)
        assertFalse("never says nothing was sent", s.notSubmitted)
        assertNull(s.operationId)
        assertNotNull("a later restore is locked too", saved.get<Long>(Vm.SUBMITTING))
    }

    // findSubmission: the history search behind reconcileWith.

    private fun op(id: String, time: Long, kind: OperationKind = OperationKind.ONCHAIN_SEND) = ActivityItem(
        operationId = id,
        kind = kind,
        time = time.toULong(),
        amount = 1_000uL,
        fee = 0uL,
        direction = Direction.OUTGOING,
        status = ActivityStatus.PENDING,
        isFinal = false,
    )

    /** Pages newest first, [size] at a time, cursors "1", "2", …; records each cursor asked for. */
    private class Pages(private val items: List<ActivityItem>, private val size: Int = 20) {
        val asked = mutableListOf<Cursor?>()

        suspend fun load(cursor: Cursor?): ActivityPage {
            asked += cursor
            val n = cursor?.toInt() ?: 0
            val chunk = items.drop(n * size).take(size)
            return ActivityPage(chunk, (n + 1).toString().takeIf { (n + 1) * size < items.size })
        }
    }

    private val since = 10_000_000L
    private val wanted = "tb1qaddress|1000"

    /** A search for a send on [wanted] terms; every operation is on them unless [terms] says otherwise. */
    private suspend fun find(pages: Pages, terms: Map<String, String?> = emptyMap(), attempt: String? = wanted) =
        findSubmission(OperationKind.ONCHAIN_SEND, Submission(since, attempt), pages::load) { terms.getOrDefault(it, wanted) }

    @Test fun `the attempt on page two is found`() = runTest(dispatcher) {
        // Twenty newer deposits push the withdrawal onto the second page.
        val deposits = (1..20).map { op("dep-$it", since + 5_000 + it, OperationKind.ONCHAIN_RECEIVE) }
        val pages = Pages(deposits + op("send", since + 1_000) + op("old", since - 3_600_000))

        assertEquals(Reconciled.Found("send"), find(pages))
        assertEquals(listOf(null, "1"), pages.asked)
    }

    @Test fun `no operation of the kind since the attempt is no match`() = runTest(dispatcher) {
        val pages = Pages((1..30).map { op("dep-$it", since + it, OperationKind.ONCHAIN_RECEIVE) } + op("old", since - 3_600_000))
        assertEquals(Reconciled.NoMatch, find(pages))
    }

    @Test fun `a payment stamped before the attempt started is not its receipt, even on the same terms`() = runTest(dispatcher) {
        for (offset in listOf(1L, 1_000L, 2_001L, 30_000L)) {
            assertEquals("at since - $offset", Reconciled.NoMatch, find(Pages(listOf(op("earlier", since - offset)))))
        }
    }

    @Test fun `a payment stamped at the start is the attempt`() = runTest(dispatcher) {
        assertEquals(Reconciled.Found("send"), find(Pages(listOf(op("send", since)))))
    }

    @Test fun `a later payment to someone else is not its receipt`() = runTest(dispatcher) {
        val other = mapOf("other" to "tb1qsomeoneelse|1000", "unreadable" to null)
        assertEquals(Reconciled.NoMatch, find(Pages(listOf(op("other", since + 1_000), op("unreadable", since + 500))), other))
        assertEquals(
            "and doesn't hide the one that is",
            Reconciled.Found("send"),
            find(Pages(listOf(op("other", since + 2_000), op("send", since + 1_000))), other),
        )
    }

    @Test fun `two payments on the same terms are unclear`() = runTest(dispatcher) {
        assertEquals(Reconciled.Unclear, find(Pages(listOf(op("b", since + 2_000), op("a", since + 1_000)))))
    }

    @Test fun `a receive has no terms, so its kind and time decide`() = runTest(dispatcher) {
        assertEquals(Reconciled.Found("only"), find(Pages(listOf(op("only", since + 1))), mapOf("only" to null), attempt = null))
    }

    @Test fun `the search stops once a page reaches back past the attempt`() = runTest(dispatcher) {
        val pages = Pages(listOf(op("send", since + 1_000)) + (1..40).map { op("old-$it", since - 120_000 - it) })
        find(pages)
        assertEquals(listOf<Cursor?>(null), pages.asked)
    }

    @Test fun `terms compare however the code was written`() {
        assertEquals(SendTerms.lightning("lnbc1pvjluezpp5"), SendTerms.lightning(" LIGHTNING:LNBC1PVJLUEZPP5 "))
        assertEquals(SendTerms.onchain("tb1qxy2k", 5uL), SendTerms.onchain("TB1QXY2K", 5uL))
        assertNotEquals("the amount counts", SendTerms.onchain("tb1qxy2k", 5uL), SendTerms.onchain("tb1qxy2k", 6uL))
        assertNotEquals("base58 is case-sensitive", SendTerms.onchain("mipcBbFg9g", 5uL), SendTerms.onchain("mipcbbfg9g", 5uL))
    }
}
