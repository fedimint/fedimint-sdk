import { Platform } from 'react-native'
import RNFS from 'react-native-fs'

// Where the wallet lives on the device, and the two small facts kept beside it: whether this
// device created the seed, and which federation was attached last.

/**
 * The SDK's directory. On iOS it is Application Support, excluded from backup, not Documents,
 * which the Files app shows and iCloud backs up: the seed is in there. Android's files directory
 * is already private to the app.
 */
const root =
  Platform.OS === 'ios'
    ? `${RNFS.LibraryDirectoryPath}/Application Support`
    : RNFS.DocumentDirectoryPath
export const dataDir = `${root}/fedimint`

/** Beside the data directory rather than inside, so the SDK's holds only what it put there. */
const createdMarker = `${root}/fedimint-created`
const lastFederationFile = `${root}/fedimint-last-federation`
/**
 * Written before a wallet is created and removed once its phrase is backed up or put off, so a
 * relaunch in between still asks for the backup.
 */
const backupPendingMarker = `${root}/fedimint-backup-pending`

/** How `dataDir` reads now: an unreadable wallet must not be taken for an empty one. */
type DataDirState = 'absent' | 'empty' | 'wallet' | 'unreadable'

async function dataDirState(): Promise<DataDirState> {
  if (!(await RNFS.exists(dataDir))) return 'absent'
  try {
    return (await RNFS.readDir(dataDir)).length > 0 ? 'wallet' : 'empty'
  } catch {
    return 'unreadable'
  }
}

/** Wallets kept beside the one in use, each as it was and out of backups, named by when. */
const keptDir = `${root}/fedimint-kept`

/** Resolves the name it was kept under. */
async function keep(dir: string): Promise<number> {
  const kept = Date.now()
  await RNFS.mkdir(keptDir, { NSURLIsExcludedFromBackupKey: true })
  await RNFS.moveFile(dir, `${keptDir}/${kept}`)
  return kept
}

/** The markers about the wallet in use that stay with it while it is kept, beside it. */
const walletMarkers = [createdMarker, lastFederationFile, backupPendingMarker]
const keptMarker = (kept: number, marker: string) =>
  `${keptDir}/${kept}-${marker.split('/').pop()}`

/** When each kept wallet was kept, newest first, for Switch wallet. */
export async function keptWallets(): Promise<number[]> {
  const entries = await RNFS.readDir(keptDir).catch(() => [])
  return entries
    .filter((entry) => entry.isDirectory())
    .map((entry) => Number(entry.name))
    .filter(Number.isFinite)
    .sort((a, b) => b - a)
}

/** Where the earlier example kept the wallet on iOS: Documents, which iCloud backs up. */
const legacyDir = `${RNFS.DocumentDirectoryPath}/fedimint`

/**
 * Moves a wallet the earlier example left in Documents on iOS to `dataDir`, once, before anything
 * looks for one: otherwise the new location reads as empty, Welcome offers a fresh wallet, and the
 * old seed stays in the iCloud-backed folder. Android's location has not changed.
 *
 * An empty or absent `dataDir` is filled from the legacy wallet. One that cannot be read is left
 * untouched and the launch stops with its reason: it may be a wallet, locked or damaged, that a
 * move would destroy, so the launch screen offers Try again instead. Beside a wallet already in
 * `dataDir`, the legacy one is kept, still out of backups, and resolves what it was kept as, for
 * the owner to choose between the two.
 */
export async function moveLegacyWallet(): Promise<number | undefined> {
  if (Platform.OS !== 'ios') return undefined
  if (!(await RNFS.exists(legacyDir))) return undefined
  const dest = await dataDirState()
  if (dest === 'wallet') return keep(legacyDir)
  if (dest === 'unreadable')
    throw new Error('the wallet storage already in place could not be read')
  await RNFS.mkdir(root)
  if (dest === 'empty') await RNFS.unlink(dataDir)
  await RNFS.moveFile(legacyDir, dataDir)
  return undefined
}

/** Creates the data directory, kept out of backups. */
export async function prepareDataDir(): Promise<string> {
  await RNFS.mkdir(dataDir, { NSURLIsExcludedFromBackupKey: true })
  return dataDir
}

// MARK: Replacing the wallet
//
// A replace deletes the open wallet, as the earlier example did, but only once the wallet that
// replaces it is open. Until then the old one waits beside `dataDir` as `replacedDir`, and a note
// written before anything moves says whether it was created on this device. A note still there at
// launch means a replace was cut short, and `undoReplace` puts the old wallet back. A later move of
// the wallet to another location has to move these two as well.
//
// Switch wallet is a replace by a kept wallet, whose old wallet is kept rather than deleted.

const replacingNote = `${root}/fedimint-replacing`
const replacedDir = `${root}/fedimint-replaced`

/** What a replace in progress needs to be undone. */
interface ReplaceNote {
  /** Whether the old wallet carried the created marker, which belongs to it alone. */
  created: boolean
  /** For a switch: the kept wallet moved in, and where it goes back to. */
  switchingTo?: number
}

/**
 * Moves the open wallet out of `dataDir`, its note written first. The created marker goes with
 * it: left in place it would tell the wallet restored next that it was created here, and Join
 * would skip the recovery that finds its funds. A switch leaves it for `finishSwitch` to keep with
 * the old wallet.
 */
export async function beginReplace(switchingTo?: number): Promise<void> {
  const note: ReplaceNote = {
    created: await RNFS.exists(createdMarker),
    switchingTo,
  }
  // Left by an earlier replace whose delete failed: the move needs the name free.
  if (await RNFS.exists(replacedDir)) await RNFS.unlink(replacedDir)
  await RNFS.writeFile(replacingNote, JSON.stringify(note))
  // A marker that will not go fails the replace, which the note then undoes.
  if (note.created && switchingTo === undefined)
    await RNFS.unlink(createdMarker)
  await RNFS.moveFile(dataDir, replacedDir)
}

/**
 * The new wallet is open: the replace is done, so the old wallet is deleted, and the federation
 * it attached last is forgotten. The note goes first: from then on a launch keeps the new wallet,
 * and an old wallet left by a kill in between is deleted by the next replace or launch.
 */
export async function finishReplace(): Promise<void> {
  await RNFS.unlink(replacingNote)
  await RNFS.unlink(lastFederationFile).catch(() => {})
  await RNFS.unlink(replacedDir).catch(() => {})
}

/** Moves kept wallet `kept` into `dataDir`, after `beginReplace(kept)`. */
export async function moveKeptIn(kept: number): Promise<void> {
  await RNFS.moveFile(`${keptDir}/${kept}`, dataDir)
}

/**
 * Kept wallet `kept` is open: the old one is kept before the note goes, so a kill in between
 * leaves nothing for a launch to delete. Its markers go with it, and the kept wallet's come back.
 * Once the old wallet is kept the switch is done, so nothing after it may fail it: a note left
 * behind is one the next launch only removes. Resolves what the old wallet was kept as.
 */
export async function finishSwitch(kept: number): Promise<number> {
  const keptAs = await keep(replacedDir)
  for (const marker of walletMarkers) {
    await RNFS.moveFile(marker, keptMarker(keptAs, marker)).catch(() =>
      RNFS.unlink(marker).catch(() => {}),
    )
    await RNFS.moveFile(keptMarker(kept, marker), marker).catch(() => {})
  }
  await RNFS.unlink(replacingNote).catch(() => {})
  return keptAs
}

/**
 * Switch wallet with neither wallet open: kept wallet `kept` into `dataDir`, the one there kept.
 * Resolves what that was kept as. One cut short is undone by `undoReplace`.
 */
export async function switchStored(kept: number): Promise<number> {
  await beginReplace(kept)
  await moveKeptIn(kept)
  return finishSwitch(kept)
}

/** Whether a replace was cut short, so `undoReplace` will move wallet directories. */
export async function replaceInterrupted(): Promise<boolean> {
  return RNFS.exists(replacingNote)
}

/**
 * Undoes a replace cut short, by a failure or by the app being killed, from wherever it stopped.
 * `dataDir` is touched only once the old wallet is out of it: before the move it is still the old
 * wallet. What a restore wrote there is dropped (the phrase recreates it), and a switched-in wallet
 * goes back to `keptDir`; with a note that cannot be read, whichever it was is kept. Without a
 * note, only an old wallet a finished replace left behind is deleted. The note goes last, so an
 * undo that fails is tried again by the next launch.
 */
export async function undoReplace(): Promise<void> {
  if (!(await RNFS.exists(replacingNote))) {
    // Tidying only, as in `finishReplace`: a leftover that will not go must not stop a launch.
    await RNFS.unlink(replacedDir).catch(() => {})
    return
  }
  const note = await readNote()
  const switched =
    note?.switchingTo === undefined
      ? undefined
      : `${keptDir}/${note.switchingTo}`
  // The old wallet out of place is what decides, not the note's contents: a note that cannot be
  // read must never leave it out, where the next launch deletes it as a finished replace's.
  if (await RNFS.exists(replacedDir)) {
    if (await RNFS.exists(dataDir)) {
      if (switched) await RNFS.moveFile(dataDir, switched)
      else if (note) await RNFS.unlink(dataDir)
      else await keep(dataDir)
    }
    await RNFS.moveFile(replacedDir, dataDir)
  }
  // Unreadable means not created here: recovering a wallet that needed none costs a scan, while
  // skipping a recovery it needed hides its funds. So too after a switch that kept the old wallet,
  // cut short while the markers moved: the marker in place may be the old wallet's.
  const switchDone = switched !== undefined && !(await RNFS.exists(switched))
  if (switchDone) await RNFS.unlink(createdMarker).catch(() => {})
  else if (note?.created) await RNFS.writeFile(createdMarker, '')
  await RNFS.unlink(replacingNote)
}

async function readNote(): Promise<ReplaceNote | undefined> {
  try {
    const note = JSON.parse(await RNFS.readFile(replacingNote))
    return typeof note?.created === 'boolean' &&
      (note.switchingTo === undefined || typeof note.switchingTo === 'number')
      ? (note as ReplaceNote)
      : undefined
  } catch {
    return undefined
  }
}

/**
 * Whether an earlier launch left a wallet in the data directory. Only a hint for which screen to
 * start on; whether that storage really opens is still the SDK's answer. A directory that cannot
 * be read counts as a wallet: its open then fails with why, rather than Welcome offering to
 * create one over it.
 */
export async function hasStoredWallet(): Promise<boolean> {
  const state = await dataDirState()
  return state === 'wallet' || state === 'unreadable'
}

export type WalletOrigin = 'created' | 'restored' | 'reopened'

/**
 * Records how the wallet just opened came about, and answers whether Join should recover for it.
 * Creating a wallet sets the marker and restoring one clears it; a reopen reads what an earlier
 * launch left.
 */
export async function recoversOnJoin(origin: WalletOrigin): Promise<boolean> {
  switch (origin) {
    case 'created':
      await RNFS.writeFile(createdMarker, '').catch(() => {})
      return false
    case 'restored':
      // A marker already absent is fine: the unlink's failure is ignored either way.
      await RNFS.unlink(createdMarker).catch(() => {})
      return true
    case 'reopened':
      // Unreadable counts as not created here: recovering a wallet that needed none costs a
      // scan, while skipping a recovery it needed hides its funds.
      return !(await RNFS.exists(createdMarker).catch(() => false))
  }
}

export async function setBackupPending(pending: boolean): Promise<void> {
  // Written before the first open, which is what creates the folder on a fresh install.
  if (pending) {
    await RNFS.mkdir(root)
    await RNFS.writeFile(backupPendingMarker, '')
  } else await RNFS.unlink(backupPendingMarker).catch(() => {})
}

/** Unreadable counts as pending: asking again only shows the phrase once more. */
export async function backupPending(): Promise<boolean> {
  return RNFS.exists(backupPendingMarker).catch(() => true)
}

/** The federation attached last, so a relaunch comes back to it. */
export async function readLastFederationId(): Promise<string | undefined> {
  // Unreadable is as good as unset: the wallet still opens, on its first federation.
  const id = await RNFS.readFile(lastFederationFile).catch(() => '')
  return id.trim() || undefined
}

export function writeLastFederationId(id: string): void {
  RNFS.writeFile(lastFederationFile, id).catch(() => {})
}
