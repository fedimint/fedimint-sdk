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
  // A shorter retry must not drop an unattached federation. Refresh an invite
  // for the same ID in place, keeping the rest of the original request.
  const codes = new Map<string, string>()
  if (previous?.kind === 'restore') {
    for (const code of previous.invites)
      codes.set(session.InviteCode.parse(code).federationId(), code)
  }
  invites.forEach((invite, i) =>
    codes.set(invite.federationId(), choice.invites[i]!),
  )
  const returnTo = !seeded
    ? undefined
    : previous?.kind === 'restore'
      ? previous.returnTo
      : previous?.kind === 'ready'
        ? ('ready' as const)
        : !previous && session.sdk.storedFederations().length
          ? ('existing-wallet' as const)
          : undefined
  await store.write({
    kind: 'restore',
    invites: [...codes.values()],
    // Keep the route back to the wallet if this additional attempt fails.
    ...(returnTo ? { returnTo } : {}),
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
after Create backup verification or all remaining requested recoveries finish.

The stage flags are non-secret progress metadata. Invite codes are **bearer credentials**,
not ordinary progress markers: keep them in app-private storage and never log them,
include them in analytics or crash reports, or expose them in a public progress file.
If you cannot keep invites privately, persist the full set of federation IDs and request
matching invites again for every ID without a recovery record. A shorter retry must
never remove outstanding IDs. Only an explicitly confirmed skip may remove an ID
from a pending Restore. Never persist a second plaintext seed.

The app-owned store below includes invites, so it must be private. It must retain its last stage across process restarts and
resolve `write` only after durable persistence. Keep one setup action in flight.
Write `ready` only after the user confirms the backup or every requested recovery
finishes. Do not treat a missing stage on an existing wallet as proof of completion:
handle that older wallet explicitly before recording it as ready.

```ts [resume-setup.ts]
import { RecoveryState_Tags, type SdkSession } from '@fedimint/react-native'

export type SetupStage =
  | { kind: 'backup' }
  | {
      kind: 'restore'
      invites: string[]
      returnTo?: 'ready' | 'existing-wallet'
    }
  | { kind: 'ready' }

export interface SetupStore {
  read(): Promise<SetupStage | undefined>
  // undefined clears the durable stage, returning to the legacy wallet route.
  write(stage: SetupStage | undefined): Promise<void>
}

/** Cancels routing for an additional Restore, preserving the previously working wallet. */
export async function cancelRestore(store: SetupStore): Promise<void> {
  const stage = await store.read()
  if (stage?.kind !== 'restore' || !stage.returnTo)
    throw new Error('Initial setup must finish before using this wallet')
  await store.write(stage.returnTo === 'ready' ? { kind: 'ready' } : undefined)
}

/** Call only after the user confirms skipping this specific federation. */
export async function skipFederation(
  session: SdkSession,
  store: SetupStore,
  id: string,
): Promise<void> {
  const stage = await store.read()
  if (stage?.kind !== 'restore') return
  const invites = stage.invites.filter(
    (code) => session.InviteCode.parse(code).federationId() !== id,
  )
  if (!invites.length) throw new Error('Add another federation first')
  if (invites.length !== stage.invites.length)
    await store.write({ ...stage, invites })
}

type ExistingWallet = {
  kind: 'existing-wallet'
  usable: string[]
  pending: string[]
  unavailable: string[]
}

export async function resumeSetup(
  session: SdkSession,
  store: SetupStore,
  confirmBackup: (words: string[]) => Promise<void>,
): Promise<
  'choose-setup' | 'check-existing-wallet' | ExistingWallet | 'wallet'
> {
  const stage = await store.read()
  if (!session.sdk.hasMnemonic()) return 'choose-setup'
  if (!stage) {
    // Older apps had no setup stage. Restore access by membership, never by seed alone.
    const stored = session.sdk.storedFederations()
    if (!stored.length) return 'check-existing-wallet'
    const wallet: ExistingWallet = {
      kind: 'existing-wallet',
      usable: [],
      pending: [],
      unavailable: [],
    }
    for (const { id } of stored) {
      try {
        await session.sdk.reopenFederation(id)
        const status = await session.sdk.recoveryStatus(id)
        if (status === undefined || status.tag === RecoveryState_Tags.Done)
          wallet.usable.push(id)
        else wallet.pending.push(id)
      } catch {
        // A failed reopen or status read must not block other memberships.
        wallet.unavailable.push(id)
      }
    }
    return wallet
  }
  if (stage.kind === 'backup') {
    // Cancellation or failure leaves backup pending for the next launch.
    await confirmBackup(session.sdk.exportMnemonic().words())
  } else if (stage.kind === 'restore') {
    if (stage.invites.length === 0)
      throw new Error('Choose federations to recover')
    const failures: unknown[] = []
    for (const code of stage.invites) {
      try {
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
          if (recorded.tag === RecoveryState_Tags.Done) continue
          recovery = await session.sdk.resumeRecovery(id)
        } else {
          recovery = await session.sdk.recover(invite)
        }
        const { progress } = recovery
        if ((await progress.awaitFinal()).tag !== RecoveryState_Tags.Done)
          throw new Error('Recovery did not complete')
      } catch (error) {
        failures.push(error)
      }
    }
    // Only finish after every remaining federation succeeds.
    if (failures.length) throw failures[0]
  } else {
    return 'wallet'
  }
  await store.write({ kind: 'ready' })
  return 'wallet'
}
```

Run this routing on every launch after opening the shared session, before enabling
Join or spending. For `existing-wallet`, show the wallet with only its `usable`
memberships enabled. An ordinary Join has no recovery record. For `pending` IDs,
use `resumeRecovery(id)` and refresh status after completion. Offer Retry for
`unavailable` IDs. Keep new Join disabled until setup history is resolved. This
upgrade path neither marks the backup verified nor writes `ready`. A new import
has a durable Restore stage and always resumes the entire saved list instead.

If routing returns `choose-setup`, offer Create/Restore. If it returns
`check-existing-wallet`, keep ordinary Join disabled while you reconcile the app's earlier
onboarding records. Resume backup verification for a known Create. For an imported wallet,
identify the intended federations and complete each recovery before recording `ready`.
Knowing the words proves neither the seed's origin nor recovery of historical funds.
If the history cannot be established, stay on the setup review screen.

Invalid invites, a seed mismatch, or a normally joined federation that cannot recover in
place are rejected before the progress write, leaving `ready` unchanged. Do not open another
active copy of the same wallet: storage claims do not protect copies in different locations.
Once an attempt starts, a network failure can leave it pending. Try every invite
before reporting a failure, so an unavailable federation cannot prevent the others
from recovering. Keep the saved list intact and offer Retry. Also offer **Skip
federation** for a specific failed federation, with explicit confirmation explaining
that its funds have not been recovered. After confirmation, call
`skipFederation(session, store, id)` and run the routing again. The last invite
cannot be skipped without adding another federation first.

For a stage with `returnTo`, show **Cancel Restore** alongside Retry and call
`cancelRestore(store)` on cancellation. A previously ready wallet returns to
`ready`; a legacy wallet clears the stage and uses the membership-based upgrade
route again. Both Skip and Cancel change app routing only. They do not delete
wallet data, forget a federation, or mark any SDK recovery complete. For every
stored federation, keep recovery and spending controls guarded by its actual SDK
status, including after routing returns `wallet`. Resume an existing recovery
record later by ID, or request the invite again for an unattached federation.

Backup verification completes Create only. Initial Restore has no previously ready
wallet to return to and stays pending until every remaining requested federation
has recovered. Both paths reuse the same session.
