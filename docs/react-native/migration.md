---
title: 'Migration: explicit wallet setup'
description: 'Opening storage no longer creates a wallet seed automatically.'
---

# Migration: explicit wallet setup

::: warning Unreleased API
These instructions require matching source-built `@fedimint/react-native` and
`@fedimint/react-native-bindings` from this change. Both latest published packages are
`0.1.0`, which does not include `hasMnemonic` or `setMnemonic`. No released package pair
ships this API yet; the first shipping pair must be documented when it is released.
Use the [pinned installation guide](./installation.md) for released packages.
:::

`openSdk` still opens one shared session. Existing wallets load their stored seed. Empty
storage opens without a seed, so discovery, invite parsing and preview can run before setup.
Opening may create a database or directory; it does not generate a mnemonic.

Read your app's persisted onboarding stage first, even when `sdk.hasMnemonic()` is true:
a stored seed does not confirm a backup or completed recovery. Resume a pending stage before
showing the wallet; see [Resume setup after restart](#resume-setup-after-restart).
On the same session, initialize only after the user chooses Create or submits Restore words.
The app already owns `session` from its shared startup module; reuse it here instead of
opening the same storage again. `store` is the private progress store defined below.
Validate the entire request before replacing a working wallet's `ready` stage.

```ts [setup.ts]
import type { SdkSession } from '@fedimint/react-native'
import type { SetupStore } from './resume-setup'

declare const session: SdkSession
declare const choice:
  { kind: 'create' } | { kind: 'restore'; words: string[]; invites: string[] }
declare const store: SetupStore

if (choice.kind === 'restore') {
  if (choice.invites.length === 0)
    throw new Error('Choose federations to recover')
  // Parse every invite before changing progress or starting any new recovery.
  const invites = choice.invites.map((code) => session.InviteCode.parse(code))
  const mnemonic = session.Mnemonic.fromWords(choice.words)
  const seeded = session.sdk.hasMnemonic()
  if (seeded) await session.sdk.setMnemonic(mnemonic) // Validate existing words.
  for (const invite of invites) {
    const id = invite.federationId()
    if (session.sdk.storedFederations().some((fed) => fed.id === id)) {
      await session.sdk.reopenFederation(id)
      if (!(await session.sdk.recoveryStatus(id)))
        throw new Error(
          'Federation was joined without recovery; in-place Restore is not supported',
        )
    }
  }
  const previous = await store.read()
  const returnToReady =
    seeded &&
    (previous?.kind === 'ready' ||
      (previous?.kind === 'restore' && previous.returnToReady))
  await store.write({
    kind: 'restore',
    invites: choice.invites,
    // Keep a route back if a later network/configuration check rejects this attempt.
    ...(returnToReady ? { returnToReady: true as const } : {}),
  })
  if (!seeded) await session.sdk.setMnemonic(mnemonic)
} else if (!session.sdk.hasMnemonic()) {
  const mnemonic = session.Mnemonic.generate()
  await store.write({ kind: 'backup' })
  await session.sdk.setMnemonic(mnemonic)
}
```

For Create, show `sdk.exportMnemonic().words()` privately and confirm the backup before joining.
For Restore, recover the user's federations. Until setup, export, join and recovery fail with
`MnemonicRequired`; **export is now fallible**. On web, also await `hasMnemonic`, mnemonic
creation/parsing, export and `words`, because those calls go through the worker.

`setMnemonic` persists the seed before reporting success. Cancellation of the await does not
cancel initialization: retry with the same words, or shut down and reopen before choosing
a new seed. Repeating the same seed is harmless; different words, corrupt storage or
wallet state without a usable seed are refused. Never
delete or replace existing wallet storage to bypass a refusal. No second opening mode or
`WalletNotFound` flag is needed.

## Resume setup after restart

`hasMnemonic()` reports whether the session has loaded or published a mnemonic, not whether
storage is empty or onboarding is complete. A false result during initialization (including
after a cancelled await) can coexist with a persisted seed. Persist the user's
Create/Restore choice and setup stage in app-owned storage **before** saving words.
Never persist another plaintext copy of the mnemonic. A Create flow must return to
backup/verification after restart until the user explicitly confirms it. A Restore
flow must retain the chosen federation invites in app-private storage, or ask the user
to provide them again, and resume recovery with
`resumeRecovery(id)` for existing recovery records, or `recover(invite)` for those
not yet attached. Wait for `RecoveryState_Tags.Done` before showing a usable wallet;
a failed or interrupted recovery is not completion. Clear the setup stage only
after backup verification or the required recoveries finish.

The stage flags are non-secret progress metadata. Invite codes are **bearer credentials**,
not ordinary progress markers: keep them in app-private storage and never log them,
include them in analytics or crash reports, or expose them in a public progress file.
If the app cannot retain them privately, persist only the pending stage and request
the invites again before continuing recovery. Never persist a second plaintext seed.

The app-owned store below includes invites, so it must be private. It must retain its last stage across process restarts and
resolve `write` only after durable persistence. Keep one setup action in flight.
Write `ready` only after the user confirms the backup or every requested recovery
finishes. Do not treat a missing stage on an existing wallet as proof of completion:
handle that older wallet explicitly before recording it as ready.

```ts [resume-setup.ts]
import { RecoveryState_Tags, type SdkSession } from '@fedimint/react-native'

export type SetupStage =
  | { kind: 'backup' }
  | { kind: 'restore'; invites: string[]; returnToReady?: true }
  | { kind: 'ready' }

export interface SetupStore {
  read(): Promise<SetupStage | undefined>
  write(stage: SetupStage): Promise<void>
}

/** Cancels routing for an additional Restore, preserving the previously working wallet. */
export async function cancelRestore(store: SetupStore): Promise<void> {
  const stage = await store.read()
  if (stage?.kind !== 'restore' || !stage.returnToReady)
    throw new Error('Initial setup must finish before using this wallet')
  await store.write({ kind: 'ready' })
}

export async function resumeSetup(
  session: SdkSession,
  store: SetupStore,
  confirmBackup: (words: string[]) => Promise<void>,
): Promise<'choose-setup' | 'check-existing-wallet' | 'wallet'> {
  const stage = await store.read()
  if (!session.sdk.hasMnemonic()) return 'choose-setup'
  if (!stage) return 'check-existing-wallet'
  if (stage.kind === 'backup') {
    // Cancellation or failure leaves backup pending for the next launch.
    await confirmBackup(session.sdk.exportMnemonic().words())
  } else if (stage.kind === 'restore') {
    if (stage.invites.length === 0)
      throw new Error('Choose federations to recover')
    for (const code of stage.invites) {
      const invite = session.InviteCode.parse(code)
      const id = invite.federationId()
      const stored = session.sdk
        .storedFederations()
        .some((fed) => fed.id === id)
      let recovery
      if (stored) {
        // recoveryStatus requires an open handle, not just an ID in storage.
        await session.sdk.reopenFederation(id)
        const recorded = await session.sdk.recoveryStatus(id)
        if (!recorded)
          throw new Error(
            'Federation was joined without recovery; in-place Restore is not supported',
          )
        recovery = await session.sdk.resumeRecovery(id)
      } else {
        recovery = await session.sdk.recover(invite)
      }
      const { progress } = recovery
      if ((await progress.awaitFinal()).tag !== RecoveryState_Tags.Done)
        throw new Error('Recovery did not complete')
    }
  } else {
    return 'wallet'
  }
  await store.write({ kind: 'ready' })
  return 'wallet'
}
```

Run this routing on every launch after opening the shared session, before enabling
Join or spending. If it returns `choose-setup`, offer Create/Restore; if it returns
`check-existing-wallet`, reconcile the app's earlier onboarding records or ask for
backup verification. Never infer `ready` from a directory or stored seed alone.

Invalid invites, a seed mismatch, or a normally joined federation that cannot recover in
place are rejected before the progress write, leaving `ready` unchanged. Do not open another
active copy of the same wallet: storage claims do not protect copies in different locations.
Once an attempt starts, a network failure can leave it pending. For a stage with `returnToReady`, show
**Cancel Restore** alongside Retry and call `cancelRestore(store)` on cancellation; the
next `resumeSetup` returns the existing wallet. This cancels the app's pending route,
not SDK recovery work already recorded for another federation. Keep that federation's
recovery/spending controls guarded by its SDK status and resume it later by ID.
Initial seed import has no previously ready wallet to return to, so its pending setup
must remain until backup or recovery completes. Both paths reuse the same session.
