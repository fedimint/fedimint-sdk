package org.fedimint.demo.wallet

import java.math.BigDecimal

/** The one place a pasted or scanned payment code is turned into what the SDK parses. */
object PaymentCodes {
    /** Trimmed and without a `lightning:` scheme, in any case, as QR codes often upper-case it. */
    fun invoice(raw: String): String {
        val text = raw.trim()
        return if (hasScheme(text, "lightning")) text.substringAfter(':').substringBefore('?') else text
    }

    fun isBitcoinUri(raw: String): Boolean = hasScheme(raw.trim(), "bitcoin")

    /** What a `bitcoin:` URI asks for. */
    sealed interface BitcoinUri {
        /** Pay [address], and exactly [sats] if the URI names an amount. */
        data class Pay(val address: String, val sats: ULong?) : BitcoinUri

        /** Not payable as written, and why. Never paid by ignoring the part that isn't understood. */
        data class Refused(val reason: String) : BitcoinUri
    }

    /**
     * Reads a BIP21 URI: `bitcoin:<address>?amount=<BTC>&…`. A `req-` parameter
     * is one the payer must understand, and this app knows none, so it refuses
     * the URI. Other parameters it doesn't use (a label, a message) are
     * optional by that same rule and are skipped.
     */
    fun bitcoin(raw: String): BitcoinUri {
        val rest = raw.trim().substringAfter(':')
        val address = rest.substringBefore('?')
        if (address.isBlank()) return BitcoinUri.Refused("That code has no bitcoin address in it.")
        val params = rest.substringAfter('?', "").split('&').filter { it.isNotEmpty() }
            .map { it.substringBefore('=').lowercase() to it.substringAfter('=', "") }
        if (params.any { (key, _) -> key.startsWith("req-") }) {
            return BitcoinUri.Refused("That payment request needs something this app doesn't support, so it can't be paid here.")
        }
        val amounts = params.filter { (key, _) -> key == "amount" }.map { (_, value) -> value }
        if (amounts.isEmpty()) return BitcoinUri.Pay(address, sats = null)
        val sats = amounts.singleOrNull()?.let(::sats)
            ?: return BitcoinUri.Refused("That payment request's amount isn't valid.")
        return BitcoinUri.Pay(address, sats)
    }

    private val DECIMAL = Regex("[0-9]{1,8}(\\.[0-9]{1,16})?|\\.[0-9]{1,16}")
    private val SATS_PER_BTC = BigDecimal(100_000_000)
    private val MAX_SATS = BigDecimal(2_100_000_000_000_000)

    /** A BIP21 amount, decimal BTC, in whole sats; null if it isn't one, rather than rounding it. */
    private fun sats(btc: String): ULong? {
        if (!DECIMAL.matches(btc)) return null
        val sats = BigDecimal(btc).multiply(SATS_PER_BTC)
        if (sats.signum() <= 0 || sats > MAX_SATS) return null
        return runCatching { sats.longValueExact().toULong() }.getOrNull()
    }

    private fun hasScheme(text: String, scheme: String) =
        text.substringBefore(':', missingDelimiterValue = "").equals(scheme, ignoreCase = true)
}
