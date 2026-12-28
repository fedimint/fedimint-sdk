package org.fedimint.demo.wallet

import org.fedimint.demo.ui.common.Scanned
import org.fedimint.demo.wallet.PaymentCodes.BitcoinUri
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Pasted and scanned codes: read once, with nothing they ask for silently dropped. */
class PaymentCodesTest {
    private val address = "tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh"

    private fun sats(amount: String) = (PaymentCodes.bitcoin("bitcoin:$address?amount=$amount") as? BitcoinUri.Pay)?.sats

    private fun refused(uri: String) = assertTrue(uri, PaymentCodes.bitcoin(uri) is BitcoinUri.Refused)

    @Test fun `a lightning scheme is stripped in any case`() {
        assertEquals("LNBC1PVJLUEZPP5", PaymentCodes.invoice("LIGHTNING:LNBC1PVJLUEZPP5"))
        assertEquals("lnbc1pvjluezpp5", PaymentCodes.invoice(" lnbc1pvjluezpp5 "))
    }

    @Test fun `a bitcoin URI keeps its amount, exactly`() {
        assertEquals(BitcoinUri.Pay(address, null), PaymentCodes.bitcoin(" bitcoin:$address "))
        assertEquals(BitcoinUri.Pay(address, 100_000uL), PaymentCodes.bitcoin("bitcoin:$address?amount=0.001"))
        assertEquals(BitcoinUri.Pay(address.uppercase(), 1uL), PaymentCodes.bitcoin("BITCOIN:${address.uppercase()}?AMOUNT=0.00000001"))
        assertEquals(2_030_000_000uL, sats("20.3"))
        assertEquals(50_000_000uL, sats(".5"))
        assertEquals("trailing zeros are still whole sats", 100_000_000uL, sats("1.0000000000"))
    }

    @Test fun `optional parameters it doesn't use are skipped`() {
        assertEquals(BitcoinUri.Pay(address, 100uL), PaymentCodes.bitcoin("bitcoin:$address?label=Shop&amount=0.000001&message=Order%201&other=1"))
    }

    @Test fun `a mandatory parameter it doesn't know refuses the whole request`() {
        refused("bitcoin:$address?req-somethingyoudontunderstand=50")
        refused("bitcoin:$address?amount=0.001&REQ-expires=1")
    }

    @Test fun `an amount it can't pay exactly is refused, not rounded or dropped`() {
        for (amount in listOf("", "0", "-1", "1e3", "0.000000001", "0 .1", "1,5", "21000001", "abc")) refused("bitcoin:$address?amount=$amount")
        refused("bitcoin:$address?amount=0.1&amount=0.2")
        refused("bitcoin:?amount=0.1")
    }

    @Test fun `codes are classified by their form`() {
        val upper = "BC1QXY2KGDYGJRSQTZQ2N0YRF2493P83KKFJHX0WLH"
        assertEquals("an upper-case address isn't notes", Scanned.Address(upper), Scanned.classify(upper))
        assertEquals(Scanned.Address(address, 100_000_000uL), Scanned.classify("bitcoin:$address?amount=1"))
        assertTrue(Scanned.classify("bitcoin:$address?req-x=1") is Scanned.Refused)
        assertEquals(Scanned.Invoice("LNBC1PVJLUEZPP5"), Scanned.classify("LIGHTNING:LNBC1PVJLUEZPP5"))
    }
}
