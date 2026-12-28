package org.fedimint.demo.ui.common

import org.fedimint.sdk.ErrorCode
import org.fedimint.sdk.RawErrorDetails
import org.fedimint.sdk.Exception as SdkException

/**
 * What to tell the user when a call fails. Branches on the stable [ErrorCode],
 * never on the message text, which is for logs and may change between releases.
 */
fun userMessage(e: Throwable): String = when (e) {
    is SdkException -> userMessage(e.code(), e.details())
    else -> e.message ?: "Something went wrong."
}

internal fun userMessage(code: ErrorCode, details: RawErrorDetails?): String =
    when (code) {
        ErrorCode.INVALID_INPUT -> "That input isn't valid."
        ErrorCode.ALREADY_JOINED -> "You've already joined this federation."
        ErrorCode.SEED_MISMATCH -> "This wallet already holds a different recovery phrase."
        ErrorCode.FEDERATION_UNREACHABLE -> "Couldn't reach the federation."
        ErrorCode.TIMEOUT -> "The federation didn't answer in time."
        ErrorCode.UNSUPPORTED_FEDERATION -> "This app can't work with that federation."
        ErrorCode.STORAGE_IN_USE -> "The wallet is already open elsewhere."
        ErrorCode.NOT_SUPPORTED -> "This federation doesn't offer that."
        // "Get a new one" would lead to paying the same thing twice.
        ErrorCode.QUOTE_EXPIRED -> if (alreadySubmitted(details)) {
            "This payment was already submitted from this wallet. Check Activity before paying again."
        } else {
            "That quote expired. Get a new one."
        }
        ErrorCode.QUOTE_CHANGED -> "The terms changed since the quote. Get a new one."
        ErrorCode.INSUFFICIENT_BALANCE -> "Not enough balance for that."
        ErrorCode.RECOVERING -> "Recovery is still running for this federation."
        ErrorCode.BALANCE_NOT_EMPTY -> "This federation still holds funds. Spend or move them first."
        ErrorCode.PENDING_OPERATIONS -> "This federation has payments still in progress. Wait for them to finish."
        ErrorCode.FEDERATION_CLOSED -> "This federation is closed. Reopen it first."
        else -> "Something went wrong ($code)."
    }

/**
 * Whether a QUOTE_EXPIRED means an earlier send already used the quote, or
 * already paid (or is paying) the same invoice, rather than that time ran out.
 *
 * The SDK hands details over as bytes in a layout it keeps stable, documented
 * on RawErrorDetails in the Rust SDK: here `expires_at: u64`, then
 * `already_executed: bool`. Anything else is not guessed at.
 */
internal fun alreadySubmitted(details: RawErrorDetails?): Boolean =
    details?.kind == "QuoteExpired" && details.payload.size == 9 && details.payload[8] == 1.toByte()
