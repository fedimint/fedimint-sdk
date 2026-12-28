package org.fedimint.demo.ui.common

import org.fedimint.demo.wallet.PaymentCodes
import org.fedimint.sdk.FederationId

/**
 * What a scanned (or pasted) code is, judged by its form only. The SDK still
 * validates it on the screen it is handed to.
 */
sealed interface Scanned {
    val text: String

    data class Invoice(override val text: String) : Scanned

    /** An on-chain address, and the amount asked for if it came in a `bitcoin:` URI that names one. */
    data class Address(override val text: String, val sats: ULong? = null) : Scanned
    data class Invite(override val text: String) : Scanned

    /** A payment request this app can't honour as written; [reason] is for the user. */
    data class Refused(override val text: String, val reason: String) : Scanned

    /** Anything else is tried as ecash notes. */
    data class Notes(override val text: String) : Scanned

    companion object {
        fun classify(raw: String): Scanned {
            val text = raw.trim()
            val lower = text.lowercase()
            return when {
                lower.startsWith("lightning:") -> Invoice(PaymentCodes.invoice(text))
                lower.startsWith("lnbc") || lower.startsWith("lntb") || lower.startsWith("lntbs") || lower.startsWith("lnbcrt") ->
                    Invoice(text)
                PaymentCodes.isBitcoinUri(text) -> when (val uri = PaymentCodes.bitcoin(text)) {
                    is PaymentCodes.BitcoinUri.Pay -> Address(uri.address, uri.sats)
                    is PaymentCodes.BitcoinUri.Refused -> Refused(text, uri.reason)
                }
                lower.startsWith("fed1") -> Invite(text)
                BECH32.matches(text) || BASE58.matches(text) -> Address(text)
                else -> Notes(text)
            }
        }

        /** Segwit addresses, in either case: QR codes carry them upper-cased. */
        private val BECH32 = Regex("^(bc1|tb1|bcrt1)[a-z0-9]{8,87}$", RegexOption.IGNORE_CASE)

        /** Legacy and P2SH addresses, mainnet and test networks. */
        private val BASE58 = Regex("^[13mn2][a-km-zA-HJ-NP-Z1-9]{25,34}$")
    }
}

/**
 * Hands a scanned code from Home to the screen that uses it.
 *
 * In memory and taken once, never a navigation argument: ecash notes are a
 * bearer instrument, and navigation arguments end up in saved state (see
 * SECURITY.md, rule 2). Lost if the process dies in between, which only means
 * scanning again.
 *
 * It is bound to the payment it was scanned for: only a screen for the same
 * federation gets it, and only as the kind of code it is, which decides the
 * rail. One its screen never took is dropped when Home is back in view, and in
 * any case expires after [TTL_MILLIS], so it can't fill a screen the user opens
 * later by hand.
 */
object ScanHandoff {
    const val TTL_MILLIS = 10_000L

    private data class Pending(val scanned: Scanned, val federationId: FederationId?, val putAt: Long)

    private var pending: Pending? = null

    /** [federationId] is the federation it is to be used with; null for an invite, which has none yet. */
    fun put(scanned: Scanned, federationId: FederationId?, now: Long = System.currentTimeMillis()) {
        pending = Pending(scanned, federationId, now)
    }

    /** The pending code, if it is a [T] for [federationId] and still fresh; it is cleared once read as one. */
    inline fun <reified T : Scanned> take(federationId: FederationId?, now: Long = System.currentTimeMillis()): T? =
        peek(federationId, now).let { it as? T }?.also { clear() }

    /** The pending code if it is for [federationId] and still fresh; an expired one is dropped. */
    fun peek(federationId: FederationId?, now: Long = System.currentTimeMillis()): Scanned? {
        val p = pending ?: return null
        if (now - p.putAt > TTL_MILLIS) {
            clear()
            return null
        }
        return p.scanned.takeIf { p.federationId == federationId }
    }

    fun clear() {
        pending = null
    }
}
