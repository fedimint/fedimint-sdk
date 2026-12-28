package org.fedimint.demo.ui.common

import org.fedimint.demo.ui.home.canUse
import org.fedimint.sdk.Capabilities
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A scanned code reaches the payment it was scanned for, once, and nothing else. */
class ScanHandoffTest {
    private val address = Scanned.Address("tb1qaddress", 1_000uL)

    @After fun tearDown() = ScanHandoff.clear()

    @Test fun `it is taken once, by the federation it was scanned for`() {
        ScanHandoff.put(address, "A", now = 0)
        assertNull("another federation's Send screen", ScanHandoff.take<Scanned.Address>("B", now = 1))
        assertNull(ScanHandoff.peek("B", now = 1))
        assertNull("a screen with no federation", ScanHandoff.take<Scanned.Address>(null, now = 1))
        assertEquals(address, ScanHandoff.take<Scanned.Address>("A", now = 1))
        assertNull("one use", ScanHandoff.take<Scanned.Address>("A", now = 1))
    }

    @Test fun `another rail doesn't take it`() {
        ScanHandoff.put(address, "A", now = 0)
        assertNull(ScanHandoff.take<Scanned.Invoice>("A", now = 1))
    }

    @Test fun `it goes when its screen is left, or with time`() {
        ScanHandoff.put(address, "A", now = 0)
        ScanHandoff.clear() // Home back in view
        assertNull(ScanHandoff.peek("A", now = 1))

        ScanHandoff.put(address, "A", now = 0)
        assertNull(ScanHandoff.peek("A", now = ScanHandoff.TTL_MILLIS + 1))
    }

    @Test fun `Home only hands over a code the federation has a rail for`() {
        val ecashOnly = Capabilities(ecash = true, lightning = false, onchain = false)
        assertTrue(ecashOnly.canUse(Scanned.Notes("notes")))
        assertFalse(ecashOnly.canUse(address))
        assertFalse(ecashOnly.canUse(Scanned.Invoice("lnbc1")))
        assertFalse("capabilities not loaded yet", (null as Capabilities?).canUse(address))
    }
}
