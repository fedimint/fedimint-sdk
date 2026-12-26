---
title: 'useOperation()'
description: 'A React hook that follows the state of an operation.'
---

# useOperation

<!-- signature: typeof useOperation -->

```ts
useOperation<S>(operation: ObservableOperation<S> | undefined, onError?: (err: unknown) => void, sessionKey?: unknown): S | undefined
```

A React hook that follows the state of an operation.

**Parameters**

| Name         | Type                                  | Description                                                                                                                   |
| ------------ | ------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `operation`  | `ObservableOperation<S> \| undefined` | Any generated operation handle.                                                                                               |
| `onError`    | `(err: unknown) => void`              | Optional. Receives a failure to observe.                                                                                      |
| `sessionKey` | `unknown`                             | Optional stable session identity or reset counter, compared with `Object.is`. Change it in the same render as the new handle. |

Change the key and handle together, or pass `undefined` as the source while reopening.
See [Session, step 03](./session.md#step-03) for an atomic update example.

**Returns.** `S | undefined`. The latest state of the operation. The final state stays after the stream ends.

**Throws.** The hook does not throw. A failure goes to onError and is never the outcome of the operation. The updates stream can report Storage, FederationClosed or Internal.

**Example**
{#example}

```tsx [example.tsx]
import {
  useOperation,
  type LnReceiveOperationLike,
} from '@fedimint/react-native'

export function useInvoiceState(
  op: LnReceiveOperationLike | undefined,
  sessionKey?: unknown,
) {
  return useOperation(
    op, // [!code focus]
    (err) => console.log('operation watch', err), // [!code focus]
    sessionKey, // [!code focus]
  )
}
```

**Used in.** [Receive, step 04](./receive.md#step-04), [Session, step 03](./session.md#step-03)
