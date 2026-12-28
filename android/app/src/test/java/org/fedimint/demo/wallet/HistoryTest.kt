package org.fedimint.demo.wallet

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.runTest
import kotlinx.coroutines.withTimeoutOrNull
import org.fedimint.sdk.ActivityStatus
import org.fedimint.sdk.EcashSendState
import org.fedimint.sdk.LightningRoute
import org.fedimint.sdk.LnReceiveState
import org.fedimint.sdk.LnSendState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Test

/** When following an operation tells Home its row is due a reload. */
@OptIn(ExperimentalCoroutinesApi::class)
class HistoryTest {
    /** A stream that reads [first] and then nothing more, as an operation that sits there. */
    private fun quiet(first: Any): Flow<Any> = flow {
        emit(first)
        awaitCancellation()
    }

    /** What [History.changes] asks: when it is due, or null if it isn't within a minute. */
    private suspend fun TestScope.dueAt(
        states: Flow<Any>,
        shown: ActivityStatus,
        quietUntil: (Any) -> Long? = { null },
    ): Long? = withTimeoutOrNull(60_000) {
        nextChange(states, shown, ::activityStatus, { testScheduler.currentTime }, quietUntil)
        testScheduler.currentTime
    }

    @Test fun `a row shown as unknown that now reads as pending is due at once`() = runTest {
        assertEquals(0L, dueAt(quiet(LnReceiveState.WaitingForPayment), ActivityStatus.UNKNOWN))
    }

    @Test fun `a first state that matches the row is only the baseline`() = runTest {
        assertNull(dueAt(quiet(LnReceiveState.WaitingForPayment), ActivityStatus.PENDING))
    }

    @Test fun `a move within pending is not a change, a final state is`() = runTest {
        val states = flow {
            emit(LnSendState.Created)
            delay(5_000)
            emit(LnSendState.Funded)
            delay(5_000)
            emit(LnSendState.Refunded)
            awaitCancellation()
        }
        assertEquals(10_000L, dueAt(states, ActivityStatus.PENDING))
    }

    @Test fun `states that end are a change`() = runTest {
        assertEquals(0L, dueAt(flowOf(LnSendState.Funded), ActivityStatus.PENDING))
    }

    @Test fun `an ecash send nobody asked to reclaim is let go until its deadline`() = runTest {
        var readOn = false
        val states = flow {
            emit(EcashSendState.CREATED)
            readOn = true // the subscription's next read: mintv2's 5 s poll of its record
            awaitCancellation()
        }
        val deadline = 86_400_000L
        val quietUntil = nextChange(states, ActivityStatus.PENDING, ::activityStatus, { testScheduler.currentTime }) { state ->
            quietUntil(state, deadline) // what History.changes passes
        }
        assertEquals(deadline, quietUntil)
        assertFalse("the subscription was let go after its first state", readOn)
    }

    @Test fun `an ecash send past its deadline, or being reclaimed, is followed`() = runTest {
        val reclaimAt: (Any) -> Long? = { state -> quietUntil(state, 1_000L) }
        val settles = flow {
            emit(EcashSendState.CREATED)
            delay(2_000)
            emit(EcashSendState.CANCELED)
        }
        testScheduler.advanceTimeBy(5_000) // past the deadline
        assertEquals(7_000L, dueAt(settles, ActivityStatus.PENDING, reclaimAt))

        val reclaiming = flow {
            emit(EcashSendState.CANCEL_REQUESTED)
            delay(2_000)
            emit(EcashSendState.CANCELED)
        }
        assertEquals(9_000L, dueAt(reclaiming, ActivityStatus.PENDING) { state -> quietUntil(state, 100_000L) })
    }

    @Test fun `an ecash send shown as unknown that now reads is due at once, deadline or not`() = runTest {
        assertEquals(0L, dueAt(quiet(EcashSendState.CREATED), ActivityStatus.UNKNOWN) { 86_400_000L })
    }

    @Test fun `only a send nobody asked to reclaim has a quiet time`() {
        assertEquals(1_000L, quietUntil(EcashSendState.CREATED, 1_000L))
        for (state in listOf(EcashSendState.CANCEL_REQUESTED, EcashSendState.REDEEMED, LnSendState.Created)) {
            assertNull("$state", quietUntil(state, 1_000L))
        }
        assertNull("no deadline, as for any other kind", quietUntil(EcashSendState.CREATED, null))
    }

    @Test fun `states read as the SDK's row statuses`() {
        assertEquals(ActivityStatus.PENDING, activityStatus(EcashSendState.CANCEL_REQUESTED))
        assertEquals(ActivityStatus.SUCCESS, activityStatus(LnSendState.Success(preimage = "00", fee = 0uL, route = LightningRoute.Internal)))
        assertEquals(ActivityStatus.REFUNDED, activityStatus(LnSendState.Refunded))
        assertEquals(ActivityStatus.CANCELED, activityStatus(LnReceiveState.Expired))
        assertEquals(ActivityStatus.UNKNOWN, activityStatus("not a state"))
    }
}
