# Sensitive data in the reference wallet

Required reading before changing how the wallet shows, stores or moves any of
the data below, or adding a screen that does. Each rule names where it is
enforced, so a change can keep it.

## What is sensitive

| Data            | Why                                                                          | Where it appears                                                          |
| --------------- | ---------------------------------------------------------------------------- | ------------------------------------------------------------------------- |
| Recovery phrase | Whoever sees it owns every federation's funds                                | Backup, Verify, Restore, Recovery phrase screens                          |
| Ecash notes     | A bearer instrument: whoever holds them can redeem them                      | Send ecash output, Redeem ecash input, operation detail (unredeemed send) |
| Seed origin     | Decides whether joining recovers funds; getting it wrong loses them for good | `WalletSetup`, `SeedOrigin`                                               |

**Invite codes may be sensitive.** Most are meant to be shared, but a private
federation's can carry an API access key, and nothing in the code's look says
so. Copying a stored one follows rule 4, and the screen says what sharing it
grants.

## Rules

1. **Screens that show or take a recovery phrase call `SecureScreen()`**
   (`ui/common/Compose.kt`). It sets `FLAG_SECURE`: no screenshots, screen
   recordings or recent-apps thumbnail. The flag is counted per window
   (`SecureFlagCounter`), because screens overlap during navigation: Verify is
   shown before Backup is disposed. Never set or clear `FLAG_SECURE` directly;
   a direct clear from one screen exposes the next.
2. **Secrets never go into saved state.** No `rememberSaveable`, no
   `SavedStateHandle`, no navigation arguments: Android may write those to disk.
   The typed phrase and pasted notes live in ViewModel memory only
   (`RestoreViewModel`, `EcashReceiveViewModel`). A code scanned on Home reaches
   its screen through `ScanHandoff` (`ui/common/Scanned.kt`), in memory and
   taken once, never as a navigation argument, because it may be notes.
3. **Secrets never go into logs.** Failures log the SDK's `ErrorCode` and
   `reason()` (`PaymentViewModel`), which carry no secrets. Don't log inputs,
   `Notes.display()` or `Mnemonic.words()`.
4. **Copying a phrase, ecash notes or an invite code goes through `copySecret()`** (`ui/common/Clipboard.kt`):
   after a warning, flagged `EXTRA_IS_SENSITIVE`, and cleared a minute later if it
   is still the clipboard's content. Android lets only the focused app read the
   clipboard, so if the wallet is in the background at that point the check runs
   again when it regains focus (`WalletActivity.onWindowFocusChanged`). The UI says
   so rather than promising a hard 60 seconds. If Android ends the process first,
   nothing clears it.
5. **The seed's origin is written before the seed exists,** synchronously
   (`commit()`), and an unknown origin counts as "may hold funds"
   (`SeedOrigin.recoverByDefault`). Otherwise a crash between restoring a seed
   and recording it would offer a plain join, which can never be recovered.
   Create and restore go through `WalletSetup`: one step at a time on the
   session's scope, writing the origin only over an empty directory, so a
   restore left mid-way still finishes and Create can't relabel its seed. A
   step that fails over an empty directory discards what it left there, store
   and record, so the next step or launch never mistakes it for a seed; if that
   discard fails, the next step retries it first and fails rather than run
   over the leftovers. The
   origin is written with a "setup pending" mark, cleared once the open
   succeeds; a launch that finds the mark (the process died mid-setup) discards
   the same way before opening anything. So no step reports success, and
   Backup never shows a phrase, until the mark's clear is durably written:
   `WalletSetup` remembers a clear that failed and retries it, since a failed
   `commit()` already reads as cleared in memory. Every launch goes through it
   too (`settleAtLaunch`), including one over a wallet left open by a process
   that outlived its activity; a retry that fails again is a launch error, not
   the wallet.
6. **No backup of app data** (`android:allowBackup="false"`): the wallet's
   storage holds the seed.
7. **Money moves once.** An operation is recorded the moment the SDK returns it,
   and a failed send drops its consumed quote (`PaymentViewModel.send`). Never
   show a send control for an operation that already exists, or may: a send can
   be tried again only after an error the SDK raises before it submits
   (`refusedBeforeSending`). After any other, or a restart mid-send, the screen
   stays locked until the history shows an operation on the same terms. Finding
   none proves nothing, since the SDK may register it later.
8. **An existing wallet is never stranded.** An update from the old demo, which
   kept the SDK's store in `filesDir`, moves it into `filesDir/wallet` with one
   rename at launch, before anything opens the SDK (`LegacyWallet`, from
   `WalletSession.prepare`). If the move fails, launch says so and offers to try
   again, rather than crash or offer another wallet beside it.

9. **A recovery phrase is never shortened.** Words that don't fit the boxes are
   refused, not dropped (`RestoreViewModel`): the start of a longer phrase can be
   a valid phrase for another wallet.
10. **A payment code is honoured as written or refused** (`PaymentCodes`). An
    amount it names is filled in; a `req-` parameter this app doesn't know
    refuses it. A scanned code reaches only the federation and rail it was
    scanned for (`ScanHandoff`).

## The debug harness

`app/src/debug/.../harness/HarnessActivity.kt` (debug builds only, for the
Appium suite) shows the seed without `FLAG_SECURE` and keeps its own wallet in
`files/harness`. It must never be moved into `src/main`.
