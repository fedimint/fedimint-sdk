package org.fedimint.demo.ui.common

import org.fedimint.sdk.ErrorCode
import org.fedimint.sdk.RawErrorDetails
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** An invoice this wallet already paid is not reported as an expired quote. */
class ErrorsTest {
    /** The SDK's layout: `expires_at` as 8 big-endian bytes, then `already_executed`. */
    private fun details(vararg last: Byte, kind: String = "QuoteExpired") =
        RawErrorDetails(version = 1u, kind = kind, payload = byteArrayOf(0, 0, 1, 2, 3, 4, 5, 1) + last)

    @Test fun `an already paid invoice points to Activity, not to a new quote`() {
        val message = userMessage(ErrorCode.QUOTE_EXPIRED, details(1))
        assertTrue(message, "already submitted" in message && "Activity" in message)
        assertFalse(message, "Get a new one" in message)
    }

    @Test fun `a quote that ran out asks for a new one`() {
        assertEquals("That quote expired. Get a new one.", userMessage(ErrorCode.QUOTE_EXPIRED, details(0)))
        assertEquals("That quote expired. Get a new one.", userMessage(ErrorCode.QUOTE_EXPIRED, null))
    }

    @Test fun `details that don't match the layout are not guessed at`() {
        assertFalse("too short, though its last byte is 1", alreadySubmitted(details()))
        assertFalse("too long", alreadySubmitted(details(1, 1)))
        assertFalse("not a bool", alreadySubmitted(details(2)))
        assertFalse("another kind", alreadySubmitted(details(1, kind = "QuoteTermsChanged")))
    }
}
