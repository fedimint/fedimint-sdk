import { Platform } from 'react-native'
import RNFS from 'react-native-fs'
import { sha256 } from '@noble/hashes/sha2.js'
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils.js'

// Where the wallet lives on the device, and the small facts kept beside it, such as whether this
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
/**
 * On a wallet that may be an older copy of another one here, and could then spend ecash twice: it
 * opens once compared with every kept wallet, or once the owner says it was used last.
 */
const olderCopyMarker = `${root}/fedimint-may-be-older-copy`
/**
 * A hash of the wallet's phrase, to compare wallets without opening them: an open resumes unfinished
 * payments, which an older copy must not do.
 */
const phraseFile = `${root}/fedimint-phrase-id`

/** Not reversible: a phrase is too random to guess. */
export function phraseId(words: string[]): string {
  return bytesToHex(sha256(utf8ToBytes(words.join(' '))))
}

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

/** Where kept wallet `kept` is. */
export const keptPath = (kept: number) => `${keptDir}/${kept}`

/** Resolves the name it was kept under. */
async function keep(dir: string, as = Date.now()): Promise<number> {
  await RNFS.mkdir(keptDir, { NSURLIsExcludedFromBackupKey: true })
  await RNFS.moveFile(dir, `${keptDir}/${as}`)
  return as
}

/** The markers about the wallet in use that stay with it while it is kept, beside it. */
const walletMarkers = [
  createdMarker,
  lastFederationFile,
  backupPendingMarker,
  olderCopyMarker,
  phraseFile,
]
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

/** What the markers say about one wallet. */
interface Markers {
  created: boolean
  backupPending: boolean
  lastFederation?: string
  mayBeOlderCopy: boolean
  phraseId?: string
}

/** One cut short by a kill reads as none. */
async function readPhraseId(path: string): Promise<string | undefined> {
  const id = await RNFS.readFile(path).catch(() => '')
  return /^[0-9a-f]{64}$/.test(id) ? id : undefined
}

async function readMarkers(at: (marker: string) => string): Promise<Markers> {
  const lastFederation = await RNFS.readFile(at(lastFederationFile)).catch(
    () => '',
  )
  return {
    created: await RNFS.exists(at(createdMarker)),
    backupPending: await RNFS.exists(at(backupPendingMarker)),
    lastFederation: lastFederation.trim() || undefined,
    mayBeOlderCopy: await RNFS.exists(at(olderCopyMarker)),
    phraseId: await readPhraseId(at(phraseFile)),
  }
}

async function writeMarkers(
  at: (marker: string) => string,
  markers: Markers,
): Promise<void> {
  const files: [string, string | undefined][] = [
    [createdMarker, markers.created ? '' : undefined],
    [backupPendingMarker, markers.backupPending ? '' : undefined],
    [lastFederationFile, markers.lastFederation],
    [olderCopyMarker, markers.mayBeOlderCopy ? '' : undefined],
    [phraseFile, markers.phraseId],
  ]
  for (const [marker, contents] of files) {
    const path = at(marker)
    if (contents !== undefined) await RNFS.writeFile(path, contents)
    else if (await RNFS.exists(path)) await RNFS.unlink(path)
  }
}

const inPlace = (marker: string) => marker

/** Where the earlier example kept the wallet on iOS: Documents, which iCloud backs up. */
const legacyDir = `${RNFS.DocumentDirectoryPath}/fedimint`
/**
 * What the previous version's wallet was kept as, until the owner chooses between it and this
 * version's: a relaunch before that asks again.
 */
const choiceFile = `${root}/fedimint-choose-wallet`

async function pendingChoice(): Promise<number | undefined> {
  const kept = Number(await RNFS.readFile(choiceFile).catch(() => ''))
  // No longer kept: it was chosen, and the app killed before the file went.
  return kept && (await RNFS.exists(keptPath(kept))) ? kept : undefined
}

/** The owner has chosen between the two wallets. */
export async function walletChosen(): Promise<void> {
  await RNFS.unlink(choiceFile)
}

/**
 * Moves a wallet the earlier example left in Documents on iOS to `dataDir`, once, before anything
 * looks for one: otherwise the new location reads as empty, Welcome offers a fresh wallet, and the
 * old seed stays in the iCloud-backed folder. Android's location has not changed.
 *
 * An empty or absent `dataDir` is filled from the legacy wallet. One that cannot be read is left
 * untouched and the launch stops with its reason: it may be a wallet, locked or damaged, that a
 * move would destroy, so the launch screen offers Try again instead. Beside a wallet already in
 * `dataDir`, the legacy one is kept, still out of backups. Resolves what it was kept as, now or by
 * an earlier launch, while the owner has yet to choose between the two.
 */
export async function moveLegacyWallet(): Promise<number | undefined> {
  if (Platform.OS !== 'ios') return undefined
  if (!(await RNFS.exists(legacyDir))) return pendingChoice()
  const dest = await dataDirState()
  if (dest === 'wallet') {
    const as = Date.now()
    // Before the move, so a kill in between still asks.
    await RNFS.writeFile(choiceFile, String(as))
    return keep(legacyDir, as)
  }
  if (dest === 'unreadable')
    throw new Error('the wallet storage already in place could not be read')
  await RNFS.mkdir(root)
  await forgetStoredPhrase()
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
// A replace keeps the open wallet, out of backups, and Switch wallet opens it again. It moves out
// of `dataDir` as `replacedDir` first, and is kept only once the wallet that replaces it is open.
// A note written before anything moves holds where it will be kept and both wallets' markers. At
// launch, a note with the old wallet still in `replacedDir` means a replace cut short, and
// `undoReplace` puts it back; with the old wallet kept, the replace is finished from the note.
// A later move of the wallet to another location has to move these two as well.
//
// Switch wallet is a replace by a kept wallet.

const replacingNote = `${root}/fedimint-replacing`
const replacedDir = `${root}/fedimint-replaced`

/** A replace in progress, enough to undo or finish it. */
interface ReplaceNote {
  /** What the old wallet is kept as. */
  keptAs: number
  /** For a switch: the kept wallet moved in, and where it goes back to. */
  switchingTo?: number
  /** The old wallet's markers, kept beside it. */
  old: Markers
  /** The markers for the wallet that replaces it. */
  new: Markers
  /** Kept wallets that may be older copies of the new one, marked once done. */
  olderCopies?: number[]
}

/** A restored wallet's: not created here, its phrase known, no federation yet. */
const restoredMarkers: Markers = {
  created: false,
  backupPending: false,
  mayBeOlderCopy: false,
}

/**
 * Moves the open wallet out of `dataDir`, its note written first. `switchingTo`: the kept wallet
 * that replaces it, else a restore; `olderCopies`: kept wallets that may be older copies of the
 * new one; `markOld`: the wallet moved out may be one too.
 */
export async function beginReplace({
  switchingTo,
  keptAs = Date.now(),
  olderCopies = [],
  markOld = false,
}: {
  switchingTo?: number
  keptAs?: number
  olderCopies?: number[]
  markOld?: boolean
} = {}): Promise<ReplaceNote> {
  const old = await readMarkers(inPlace)
  const note: ReplaceNote = {
    keptAs,
    switchingTo,
    old: { ...old, mayBeOlderCopy: old.mayBeOlderCopy || markOld },
    new:
      switchingTo === undefined
        ? restoredMarkers
        : {
            ...(await readMarkers((marker) => keptMarker(switchingTo, marker))),
            // Switched in only once compared with the others, or chosen by the owner.
            mayBeOlderCopy: false,
          },
    olderCopies,
  }
  // Only a wallet from an earlier version of this example: kept, never deleted.
  if (await RNFS.exists(replacedDir)) await keep(replacedDir)
  await RNFS.writeFile(replacingNote, JSON.stringify(note))
  await RNFS.moveFile(dataDir, replacedDir)
  return note
}

/**
 * The new wallet is open: the old one is kept, which is what makes the replace done, then the
 * markers follow from the note. Resolves what the old wallet was kept as.
 */
export async function finishReplace(note: ReplaceNote): Promise<number> {
  await keep(replacedDir, note.keptAs)
  await settle(note)
  return note.keptAs
}

/** The markers of a replace whose old wallet is kept, then the note. Safe to run again. */
async function settle(note: ReplaceNote): Promise<void> {
  await writeMarkers((marker) => keptMarker(note.keptAs, marker), note.old)
  await writeMarkers(inPlace, note.new)
  for (const kept of note.olderCopies ?? []) await markOlderCopy(kept)
  if (note.switchingTo !== undefined)
    for (const marker of walletMarkers)
      await RNFS.unlink(keptMarker(note.switchingTo, marker)).catch(() => {})
  await RNFS.unlink(replacingNote)
}

/** Moves kept wallet `kept` into `dataDir`, after `beginReplace({ switchingTo: kept })`. */
export async function moveKeptIn(kept: number): Promise<void> {
  await RNFS.moveFile(`${keptDir}/${kept}`, dataDir)
}

/**
 * Switch wallet with neither wallet open: kept wallet `kept` into `dataDir`, the one there kept,
 * with `beginReplace`'s `options`. Resolves what that was kept as. One cut short is undone by
 * `undoReplace`.
 */
export async function switchStored(
  kept: number,
  options: { keptAs?: number; olderCopies?: number[]; markOld?: boolean } = {},
): Promise<number> {
  const note = await beginReplace({ ...options, switchingTo: kept })
  await moveKeptIn(kept)
  return finishReplace(note)
}

/** Whether a replace was cut short, so `undoReplace` will move wallet directories. */
export async function replaceInterrupted(): Promise<boolean> {
  return RNFS.exists(replacingNote)
}

/**
 * Undoes a replace cut short, by a failure or by the app being killed, from wherever it stopped,
 * or finishes it once the old wallet is kept. `dataDir` is touched only once the old wallet is
 * out of it: before the move it is still the old wallet. What a restore wrote there is dropped
 * (the phrase recreates it), and a switched-in wallet goes back to `keptDir`; with a note that
 * cannot be read, whichever it was is kept. The note goes last, so an undo that fails is tried
 * again by the next launch.
 */
export async function undoReplace(): Promise<void> {
  if (!(await RNFS.exists(replacingNote))) return
  const note = await readNote()
  if (note && (await RNFS.exists(`${keptDir}/${note.keptAs}`)))
    return settle(note)
  // The old wallet out of place is what decides, not the note's contents: a note that cannot be
  // read must never leave it out.
  if (await RNFS.exists(replacedDir)) {
    if (await RNFS.exists(dataDir)) {
      if (note?.switchingTo !== undefined)
        await RNFS.moveFile(dataDir, `${keptDir}/${note.switchingTo}`)
      else if (note) await RNFS.unlink(dataDir)
      else await keep(dataDir)
    }
    await RNFS.moveFile(replacedDir, dataDir)
  }
  // Without the note, the markers in place may be either wallet's. Not created here and not
  // backed up is the safe side: a recovery scan and the phrase shown once more.
  if (!note) {
    const { lastFederation, mayBeOlderCopy } = await readMarkers(inPlace)
    await writeMarkers(inPlace, {
      created: false,
      backupPending: true,
      lastFederation,
      mayBeOlderCopy,
    })
  }
  await RNFS.unlink(replacingNote)
}

function isMarkers(value: unknown): value is Markers {
  const markers = value as Markers | undefined
  return (
    typeof markers?.created === 'boolean' &&
    typeof markers.backupPending === 'boolean' &&
    (markers.lastFederation === undefined ||
      typeof markers.lastFederation === 'string') &&
    typeof markers.mayBeOlderCopy === 'boolean' &&
    (markers.phraseId === undefined || typeof markers.phraseId === 'string')
  )
}

async function readNote(): Promise<ReplaceNote | undefined> {
  try {
    const note = JSON.parse(await RNFS.readFile(replacingNote))
    return typeof note?.keptAs === 'number' &&
      (note.switchingTo === undefined ||
        typeof note.switchingTo === 'number') &&
      isMarkers(note.old) &&
      isMarkers(note.new) &&
      (note.olderCopies === undefined ||
        (Array.isArray(note.olderCopies) &&
          note.olderCopies.every((kept: unknown) => typeof kept === 'number')))
      ? (note as ReplaceNote)
      : undefined
  } catch {
    return undefined
  }
}

const phrasePath = (kept?: number) =>
  kept === undefined ? phraseFile : keptMarker(kept, phraseFile)

/** The phrase hash of the wallet in `dataDir`, or of kept wallet `kept`, if one was saved. */
export async function savedPhraseId(
  kept?: number,
): Promise<string | undefined> {
  return readPhraseId(phrasePath(kept))
}

/** Not saved is safe: the wallet is opened to compare it. */
export async function savePhraseId(id: string, kept?: number): Promise<void> {
  await RNFS.writeFile(phrasePath(kept), id).catch(() => {})
}

/** Before a new wallet takes `dataDir`: a hash there is an earlier wallet's. */
export async function forgetStoredPhrase(): Promise<void> {
  if (await RNFS.exists(phraseFile)) await RNFS.unlink(phraseFile)
}

/** Marks kept wallet `kept` as a possible older copy. */
export async function markOlderCopy(kept: number): Promise<void> {
  await RNFS.writeFile(keptMarker(kept, olderCopyMarker), '')
}

/** The kept wallets marked as possible older copies. */
export async function olderCopies(): Promise<number[]> {
  const older: number[] = []
  for (const kept of await keptWallets())
    if (await RNFS.exists(keptMarker(kept, olderCopyMarker))) older.push(kept)
  return older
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

/**
 * Written before onboarding restores a phrase and removed once it is open. One cut short can leave
 * storage with no seed, where the next open would create a wallet nobody was shown the phrase of.
 */
const restoringMarker = `${root}/fedimint-restoring`

/** Not over a wallet already stored: `undoRestore` would delete it. */
export async function beginRestore(): Promise<void> {
  if (await hasStoredWallet()) return
  await RNFS.mkdir(root)
  await RNFS.writeFile(restoringMarker, '')
  // Any here are an earlier wallet's: iCloud can bring them back to a new phone without it.
  await writeMarkers(inPlace, restoredMarkers)
}

export async function restoreInterrupted(): Promise<boolean> {
  return RNFS.exists(restoringMarker)
}

/** Throws if the marker stays, as the next launch would then delete the wallet. */
export async function finishRestore(): Promise<void> {
  if (await restoreInterrupted()) await RNFS.unlink(restoringMarker)
}

/** Deletes what a restore cut short left: the phrase recreates it. */
export async function undoRestore(): Promise<void> {
  if (await RNFS.exists(dataDir)) await RNFS.unlink(dataDir)
  await RNFS.unlink(restoringMarker)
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
