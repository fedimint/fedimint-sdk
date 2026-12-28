package org.fedimint.demo.ui.common

import java.util.Locale
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Before
import org.junit.Test

/** Amounts to approve are shown exactly. */
class FormatTest {
    private val default = Locale.getDefault()

    @Before fun setUp() = Locale.setDefault(Locale.US)

    @After fun tearDown() = Locale.setDefault(default)

    @Test fun `whole sats have no decimals`() {
        assertEquals("0", exactSats(0uL))
        assertEquals("12,345", exactSats(12_345_000uL))
    }

    @Test fun `msats are never dropped`() {
        assertEquals("0.500", exactSats(500uL))
        assertEquals("1.001", exactSats(1_001uL))
        assertEquals("12,345.678", exactSats(12_345_678uL))
        assertEquals("18,446,744,073,709,551.615", exactSats(ULong.MAX_VALUE))
    }
}
