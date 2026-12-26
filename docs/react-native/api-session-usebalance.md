---
title: 'useBalance()'
description: 'A React hook that follows the balance of a federation.'
---

# useBalance

<!-- signature: typeof useBalance -->

```ts
useBalance(federation: FederationLike | undefined, onError?: (err: unknown) => void, sessionKey?: unknown): Amount | undefined
```

A React hook that follows the balance of a `federation`.

**Parameters**

| Name         | Type                          | Description                                                                                                                   |
| ------------ | ----------------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `federation` | `FederationLike \| undefined` | The `federation` to watch.                                                                                                    |
| `onError`    | `(err: unknown) => void`      | Optional. Receives the failure of the stream.                                                                                 |
| `sessionKey` | `unknown`                     | Optional stable session identity or reset counter, compared with `Object.is`. Change it in the same render as the new handle. |

Change the key and handle together, or pass `undefined` as the source while reopening.
See [Session, step 03](./session.md#step-03) for an atomic update example.

**Returns.** `Amount | undefined`. The live balance in msat (a bigint). It is `undefined` until the first value arrives, and after a failure.

**Throws.** The hook does not throw. It reports a failure to onError, with FederationClosed once the federation or the SDK is closed. It does not retry.

**Example**
{#example}

```tsx [example.tsx]
import { useBalance, type FederationLike } from '@fedimint/react-native'

export function useBalanceSats(
  fed: FederationLike | undefined,
  sessionKey?: unknown,
) {
  const msat = useBalance(
    fed, // [!code focus]
    (err) => console.log('balance watch', err), // [!code focus]
    sessionKey, // [!code focus]
  )
  return msat === undefined ? undefined : msat / 1000n
}
```

**Used in.** [Quickstart, step 02](./quickstart.md#step-02), [Balance, step 02](./balance.md#step-02), [Session, step 03](./session.md#step-03)
