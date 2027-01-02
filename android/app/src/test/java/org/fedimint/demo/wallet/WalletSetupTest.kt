package org.fedimint.demo.wallet

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.advanceUntilIdle
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The seed's origin is written only for a directory with no seed, and a
 * restore left mid-way still finishes, so Create can't relabel its seed.
 */
@OptIn(ExperimentalCoroutinesApi::class)
class WalletSetupTest {
    /** The SDK's side: a directory that holds a seed once an open has persisted one. */
    private class Fake(var hasSeed: Boolean = false) {
        var open = false
        val origins = mutableListOf<SeedOrigin>()
        val opens = mutableListOf<String?>()

        /** When set, an open persists the seed and then waits here before publishing. */
        var pauseAfterPersist: CompletableDeferred<Unit>? = null

        /** When set, the next open leaves the SDK's files behind (no seed) and then fails. */
        var failNextOpen = false
        var discards = 0

        /** When set, the next discard fails and leaves everything as it was (a file it couldn't delete). */
        var failNextDiscard = false

        /**
         * When set, the next discard deletes the files and clears the marks, but the
         * preferences commit fails: memory reads cleared, the disk still says pending.
         */
        var failNextDiscardCommit = false

        /** Every call to discard, failed ones included. */
        var discardAttempts = 0

        /**
         * The "setup pending" mark as Android's preferences hold it: in memory and
         * on disk. A commit changes memory first and doesn't roll it back when the
         * disk write fails.
         */
        var pending = false
        var pendingOnDisk = false

        /** When set, the next attempt to clear the mark fails to write (a disk-full commit). */
        var failNextFinish = false

        /** A new process: preferences are read back from disk, and nothing is open. */
        fun restart() {
            pending = pendingOnDisk
            open = false
        }

        fun setup(scope: TestScope) = WalletSetup<String>(
            // Like the session's: a supervisor, so a refused step fails only its caller.
            scope = CoroutineScope(SupervisorJob() + StandardTestDispatcher(scope.testScheduler)),
            hasSeed = { hasSeed },
            generate = { "generated" },
            isOpen = { open },
            recordOrigin = {
                origins += it
                pending = true
                pendingOnDisk = true
            },
            finish = {
                pending = false
                if (failNextFinish) {
                    failNextFinish = false
                    throw IllegalStateException("Couldn't finish the wallet's setup.")
                }
                pendingOnDisk = false
            },
            isPending = { pending },
            discardFresh = {
                discardAttempts++
                if (failNextDiscard) {
                    failNextDiscard = false
                    throw IllegalStateException("Couldn't clear an unfinished wallet setup.")
                }
                hasSeed = false
                pending = false
                origins.clear()
                if (failNextDiscardCommit) {
                    failNextDiscardCommit = false
                    throw IllegalStateException("Couldn't clear an unfinished wallet setup.")
                }
                discards++
                hasSeed = false
                pending = false
                pendingOnDisk = false
                origins.clear()
            },
            open = { mnemonic ->
                opens += mnemonic
                if (failNextOpen) {
                    failNextOpen = false
                    hasSeed = true // LOCK and db/ exist; the seed was never written
                    throw IllegalStateException("ENTROPY")
                }
                if (!open) {
                    hasSeed = true
                    pauseAfterPersist?.await()
                    open = true
                }
            },
        )
    }

    @Test fun `passive reopen stays seedless until explicit Create and never regenerates`() = runTest {
        val fake = Fake()
        val setup = fake.setup(this)
        assertFalse(setup.reopen())
        assertTrue(fake.opens.isEmpty())
        assertTrue(fake.origins.isEmpty())
        setup.create()
        assertEquals(listOf("generated"), fake.opens)
        fake.restart()
        assertTrue(fake.setup(this).reopen())
        assertEquals(listOf("generated"), fake.opens)
    }

    @Test fun `leaving Restore after the seed is stored, then Create, keeps it restored`() = runTest {
        val fake = Fake().apply { pauseAfterPersist = CompletableDeferred() }
        val setup = fake.setup(this)

        // Restore starts, the SDK stores the imported seed, and the user backs out.
        val restoring = launch { setup.restore("imported words") }
        advanceUntilIdle()
        assertTrue("the seed is stored", fake.hasSeed)
        restoring.cancel()

        // Welcome's Create, while that restore is still finishing.
        val creating = launch { setup.create() }
        advanceUntilIdle()
        fake.pauseAfterPersist!!.complete(Unit)
        advanceUntilIdle()

        assertTrue(creating.isCompleted)
        assertEquals("only the restore recorded an origin", listOf(SeedOrigin.RESTORED), fake.origins)
        assertEquals("the restore finished, then Create opened that seed", listOf("imported words", null), fake.opens)
        assertTrue(fake.open)
    }

    @Test fun `Create over a seed that is already stored records nothing`() = runTest {
        val fake = Fake(hasSeed = true)
        fake.setup(this).create()
        assertEquals(emptyList<SeedOrigin>(), fake.origins)
        assertEquals(listOf<String?>(null), fake.opens)
    }

    @Test fun `a fresh create and a fresh restore record their origin before the seed exists`() = runTest {
        val created = Fake()
        created.setup(this).create()
        assertEquals(listOf(SeedOrigin.CREATED), created.origins)

        val restored = Fake()
        restored.setup(this).restore("words")
        assertEquals(listOf(SeedOrigin.RESTORED), restored.origins)
    }

    @Test fun `Restore cannot ignore supplied words when a stored seed is found`() = runTest {
        val fake = Fake(hasSeed = true)
        assertTrue(runCatching { fake.setup(this).restore("other words") }.isFailure)
        assertTrue(fake.opens.isEmpty())
        assertTrue(fake.origins.isEmpty())
        assertEquals(0, fake.discards)
    }

    @Test fun `restoring once a wallet is open is refused`() = runTest {
        val fake = Fake(hasSeed = true).apply { open = true }
        val result = runCatching { fake.setup(this).restore("other words") }
        assertTrue(result.isFailure)
        assertEquals(emptyList<String?>(), fake.opens)
    }

    @Test fun `a failed create is undone, so a later restore is labelled restored`() = runTest {
        val fake = Fake().apply { failNextOpen = true }
        val setup = fake.setup(this)

        assertTrue(runCatching { setup.create() }.isFailure)
        assertEquals("the half-made store is discarded", 1, fake.discards)
        assertFalse("the directory reads as empty again, so a relaunch shows Welcome", fake.hasSeed)
        assertEquals("no CREATED left behind", emptyList<SeedOrigin>(), fake.origins)

        setup.restore("imported words")
        assertEquals(listOf(SeedOrigin.RESTORED), fake.origins)
        assertTrue(fake.open)
    }

    @Test fun `a failed step over an existing seed discards nothing`() = runTest {
        val fake = Fake(hasSeed = true).apply { failNextOpen = true }
        assertTrue(runCatching { fake.setup(this).create() }.isFailure)
        assertEquals(0, fake.discards)
        assertTrue(fake.hasSeed)
    }

    @Test fun `a setup the process died in is discarded at the next launch`() = runTest {
        // Restore recorded its origin and the SDK made its files, then the process died.
        val fake = Fake().apply {
            origins += SeedOrigin.RESTORED
            pending = true
            pendingOnDisk = true
            hasSeed = true
        }

        assertTrue(fake.setup(this).settleAtLaunch())
        assertFalse("Welcome again, not a seed nobody has seen", fake.hasSeed)
        assertEquals(emptyList<SeedOrigin>(), fake.origins)
    }

    @Test fun `a finished setup is never discarded`() = runTest {
        val fake = Fake()
        val setup = fake.setup(this)
        setup.restore("words")
        assertFalse("the pending mark is cleared once open succeeds", fake.pending)

        fake.restart() // a later launch, before opening
        assertFalse(fake.setup(this).settleAtLaunch())
        assertTrue(fake.hasSeed)
        assertEquals(listOf(SeedOrigin.RESTORED), fake.origins)
    }

    @Test fun `a failed clear of the pending mark fails the step, and a retry clears it`() = runTest {
        val fake = Fake().apply { failNextFinish = true }
        val setup = fake.setup(this)

        assertTrue("the user sees the failure", runCatching { setup.create() }.isFailure)
        assertFalse("memory already reads cleared", fake.pending)
        assertTrue("but the disk still says pending", fake.pendingOnDisk)

        setup.create() // Try again: the wallet is open now, and the mark is cleared on disk
        assertFalse(fake.pendingOnDisk)

        // The next launch keeps the wallet whose phrase Backup is now showing.
        fake.restart()
        assertFalse(fake.setup(this).settleAtLaunch())
        assertTrue(fake.hasSeed)
        assertEquals(listOf(SeedOrigin.CREATED), fake.origins)
    }

    @Test fun `a retry that fails to clear the mark fails too, so no phrase is shown over it`() = runTest {
        val fake = Fake().apply { failNextFinish = true }
        val setup = fake.setup(this)
        assertTrue(runCatching { setup.create() }.isFailure)

        fake.failNextFinish = true
        assertTrue("the retry doesn't report success", runCatching { setup.create() }.isFailure)
        assertTrue(fake.pendingOnDisk)

        // Without a successful step nothing was shown, so the next launch may discard it.
        fake.restart()
        assertTrue(fake.setup(this).settleAtLaunch())
        assertFalse(fake.hasSeed)
    }

    @Test fun `a relaunch over the open wallet retries a failed completion before showing it`() = runTest {
        // Create opened the wallet, but clearing the mark failed to write.
        val fake = Fake().apply { failNextFinish = true }
        val setup = fake.setup(this)
        assertTrue(runCatching { setup.create() }.isFailure)
        assertTrue(fake.open)
        assertFalse("memory reads cleared", fake.pending)

        // The activity is recreated in the same process: a new launch, the same session.
        fake.failNextFinish = true
        assertTrue("the launch fails, so Backup isn't shown", runCatching { setup.settleAtLaunch() }.isFailure)
        assertTrue(fake.pendingOnDisk)
        assertTrue("nothing was discarded while open", fake.hasSeed)

        // Try again on the launch screen: the clear is written this time.
        assertFalse(setup.settleAtLaunch())
        assertFalse(fake.pendingOnDisk)

        // A process restart keeps the wallet whose phrase Backup goes on to show.
        fake.restart()
        assertFalse(fake.setup(this).settleAtLaunch())
        assertTrue(fake.hasSeed)
        assertEquals(listOf(SeedOrigin.CREATED), fake.origins)
    }

    @Test fun `a relaunch over an open wallet with nothing owed writes nothing`() = runTest {
        val fake = Fake()
        val setup = fake.setup(this)
        setup.create()
        fake.failNextFinish = true // would fail if launch tried to clear again
        assertFalse(setup.settleAtLaunch())
        assertTrue(fake.failNextFinish)
    }

    @Test fun `a failed create whose cleanup also failed is cleaned before a restore`() = runTest {
        val fake = Fake().apply {
            failNextOpen = true
            failNextDiscard = true
        }
        val setup = fake.setup(this)
        assertTrue(runCatching { setup.create() }.isFailure)
        assertTrue("the SDK's files are still there", fake.hasSeed)
        assertEquals(listOf(SeedOrigin.CREATED), fake.origins)

        setup.restore("imported words")
        assertEquals("the leftovers were discarded first", 1, fake.discards)
        assertEquals("so the restore is recorded as one", listOf(SeedOrigin.RESTORED), fake.origins)
        assertTrue(fake.open)
        assertFalse(fake.pendingOnDisk)
    }

    @Test fun `a step refuses to run while a failed cleanup still can't be finished`() = runTest {
        val fake = Fake().apply {
            failNextOpen = true
            failNextDiscard = true
        }
        val setup = fake.setup(this)
        assertTrue(runCatching { setup.create() }.isFailure)

        fake.failNextDiscard = true
        assertTrue("refused, not run over the leftovers", runCatching { setup.restore("imported words") }.isFailure)
        assertEquals("nothing opened over them", listOf<String?>("generated"), fake.opens)
        assertEquals(listOf(SeedOrigin.CREATED), fake.origins)

        // A relaunch discards them too.
        fake.restart()
        assertTrue(fake.setup(this).settleAtLaunch())
        assertFalse(fake.hasSeed)
    }

    // The cases above fail a cleanup before it clears the pending mark, so the mark alone sends
    // the next step back to it. These fail it after: the files are gone and memory reads cleared,
    // but the commit didn't reach the disk, so only the debt WalletSetup keeps remembers it.

    @Test fun `a cleanup whose commit failed is retried by the next step`() = runTest {
        val fake = Fake().apply {
            failNextOpen = true
            failNextDiscardCommit = true
        }
        val setup = fake.setup(this)
        assertTrue(runCatching { setup.create() }.isFailure)
        assertFalse("the files are gone", fake.hasSeed)
        assertFalse("memory reads cleared", fake.pending)
        assertTrue("the disk still says pending", fake.pendingOnDisk)

        setup.restore("imported words")
        assertEquals("the restore retried the cleanup first", 2, fake.discardAttempts)
        assertEquals(listOf(SeedOrigin.RESTORED), fake.origins)
        assertTrue(fake.open)
        assertFalse(fake.pendingOnDisk)
    }

    @Test fun `no step runs while a cleanup whose commit failed still fails`() = runTest {
        val fake = Fake().apply {
            failNextOpen = true
            failNextDiscardCommit = true
        }
        val setup = fake.setup(this)
        assertTrue(runCatching { setup.create() }.isFailure)

        fake.failNextDiscardCommit = true
        assertTrue("refused", runCatching { setup.restore("imported words") }.isFailure)
        fake.failNextDiscardCommit = true
        assertTrue("refused again", runCatching { setup.create() }.isFailure)
        assertEquals("each step retried the cleanup", 3, fake.discardAttempts)
        assertEquals("and opened nothing", listOf<String?>("generated"), fake.opens)
        assertTrue(fake.pendingOnDisk)

        // The activity is recreated in the same process: launch retries it too.
        fake.failNextDiscardCommit = true
        assertTrue(runCatching { setup.settleAtLaunch() }.isFailure)
        assertEquals(4, fake.discardAttempts)

        // A new process reads the mark back from disk, and its launch discards.
        fake.restart()
        assertTrue(fake.setup(this).settleAtLaunch())
        assertFalse(fake.pendingOnDisk)
    }
}
