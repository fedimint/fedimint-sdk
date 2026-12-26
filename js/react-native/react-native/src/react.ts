import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { Amount, FederationLike } from '@fedimint/react-native-bindings'

/** The pull cursor every generated `…Updates` object has. */
interface Updates<T> {
  next(asyncOpts_?: { signal: AbortSignal }): Promise<T | undefined>
  /** On every generated cursor, but absent from the `…Like` interfaces. */
  uniffiDestroy?(): void
}

/** Any generated operation (`EcashSendOperationLike`, `LnReceiveOperationLike`, …). */
export interface ObservableOperation<S> {
  id(): string
  updates(): Updates<S>
}

/**
 * The federation's balance in msat, live. `undefined` until the first value arrives, and while
 * `federation` is `undefined`.
 *
 * The subscription is keyed on `federation.id()`, so a new handle for the same federation does
 * not restart it. A stream that fails (`FederationClosed` once the federation or the SDK is
 * closed) is reported to `onError`, the balance goes back to `undefined`, and it is not
 * retried. Pass a stable `sessionKey` (the open session or a reset counter) and change it
 * after reopening to restart even when the federation id stays the same. Keys are compared
 * with `Object.is`; do not create a new key on every render. Publish the new key and handle
 * in the same render (for example in one state object), or pass `undefined` as the source
 * while reopening. Changing the key with an old closed handle starts a failed subscription;
 * a later same-id handle alone does not retry it.
 */
export function useBalance(
  federation: FederationLike | undefined,
  onError?: (err: unknown) => void,
  sessionKey?: unknown,
): Amount | undefined {
  return useUpdates(federation, (f) => f.balanceUpdates(), onError, sessionKey)
}

/**
 * The operation's state, live. `undefined` until the first state arrives, and while
 * `operation` is `undefined`. The final state stays after the stream ends.
 *
 * Keyed on `operation.id()`. A failure to observe is reported to `onError`, the state goes back
 * to `undefined`, and it is not retried; it is never the operation's outcome, which is a state.
 * Change `sessionKey` together with the reopened handle, or pass `undefined` while reopening.
 * A later same-id handle alone does not restart a subscription opened with an old handle.
 */
export function useOperation<S>(
  operation: ObservableOperation<S> | undefined,
  onError?: (err: unknown) => void,
  sessionKey?: unknown,
): S | undefined {
  return useUpdates(operation, (o) => o.updates(), onError, sessionKey)
}

/**
 * Pulls `open(source)`'s cursor while the source id and session key stay the same. The first `next()` is the
 * current value, and `undefined` is the clean end. Unmounting or a new id aborts the pending
 * `next()`. Changing the session key also aborts and clears the previous value.
 */
function useUpdates<Source extends { id(): string }, T>(
  source: Source | undefined,
  open: (source: Source) => Updates<T>,
  onError: ((err: unknown) => void) | undefined,
  sessionKey: unknown,
): T | undefined {
  const key = source?.id()
  const [latest, setLatest] = useState<{
    key: string
    sessionKey: unknown
    value: T
  }>()
  // Read when a failure arrives. Set at commit, so a render React abandons cannot replace it.
  const onErrorRef = useRef(onError)
  useLayoutEffect(() => {
    onErrorRef.current = onError
  })

  useEffect(() => {
    // The committed source. Keyed on its id, so a new handle each render does not resubscribe.
    const current = source
    if (key === undefined || current === undefined) return
    const controller = new AbortController()
    const { signal } = controller
    const pull = async () => {
      let updates: Updates<T> | undefined
      try {
        updates = open(current)
        for (;;) {
          const value = await updates.next({ signal })
          if (signal.aborted || value === undefined) return
          setLatest({ key, sessionKey, value })
        }
      } catch (err) {
        if (signal.aborted) return
        // A stopped stream must not look live.
        setLatest(undefined)
        try {
          onErrorRef.current?.(err)
        } catch (thrown) {
          // A throwing handler must not become an unhandled rejection of `pull()`.
          console.error(thrown)
        }
      } finally {
        // The cursor holds the federation and its storage claim; do not wait for GC to free it.
        updates?.uniffiDestroy?.()
      }
    }
    void pull()
    return () => {
      controller.abort()
      // Without this, the same id coming back would show the old value until its cursor yields.
      setLatest(undefined)
    }
  }, [key, sessionKey])

  return latest !== undefined &&
    latest.key === key &&
    Object.is(latest.sessionKey, sessionKey)
    ? latest.value
    : undefined
}
