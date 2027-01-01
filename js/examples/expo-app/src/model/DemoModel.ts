import { useEffect, useRef, useSyncExternalStore } from 'react'
import {
  ActivityItem,
  Capabilities,
  Cursor,
  EcashQuoteLike,
  EcashSendOperationLike,
  EcashSendState,
  ErrorCode,
  FederationInfo,
  FederationLike,
  FederationPreview,
  FederationStatus,
  FederationStatus_Tags,
  InviteCode,
  InviteCodeLike,
  LnQuoteLike,
  LnReceiveState,
  LnSendState,
  Network,
  Notes,
  NotesLike,
  OnchainDepositsLike,
  OnchainQuoteLike,
  OnchainReceiveState,
  OnchainSendState,
  RecoveryState,
  RecoveryState_Tags,
  SdkLike,
  EcashReceiveState_Tags,
  Mnemonic,
  openSdk,
  type SdkSession,
} from '@fedimint/react-native'
import { describe, isAbort, reason, sdkError } from './errors'
import {
  backupPending,
  beginReplace,
  beginRestore,
  finishReplace,
  finishRestore,
  forgetStoredPhrase,
  hasStoredWallet,
  keptPath,
  keptWallets,
  markOlderCopy,
  moveKeptIn,
  moveLegacyWallet,
  olderCopies,
  phraseId,
  prepareDataDir,
  readLastFederationId,
  recoversOnJoin,
  replaceInterrupted,
  restoreInterrupted,
  savedPhraseId,
  savePhraseId,
  setBackupPending,
  switchStored,
  undoReplace,
  undoRestore,
  walletChosen,
  writeLastFederationId,
  type WalletOrigin,
} from './storage'
import { authenticateOwner } from './auth'

/** The Mutinynet test federation Join is pre-filled with. */
const testnetFederationCode =
  'fed11qgqrgvnhwden5te0v9k8q6rp9ekh2arfdeukuet595cr2ttpd3jhq6rzve6zuer9wchxvetyd938gcewvdhk6tcqq' +
  'ysptkuvknc7erjgf4em3zfh90kffqf9srujn6q53d6r056e4apze5cw27h75'

/** Names a result line, so each section can render its own outcome. */
export type Section =
  | 'wallet'
  | 'join'
  | 'lnReceive'
  | 'ecashReceive'
  | 'ecashSend'
  | 'lnPay'
  | 'deposit'
  | 'onchainSend'
  | 'activity'
  /** Reclaiming the last ecash send, kept apart from `ecashSend`. */
  | 'ecashReclaim'
  /** Following, or resuming, the attached federation's seed recovery. */
  | 'recovery'
  /** Attaching another federation this storage already holds. */
  | 'switching'
  /** Replacing the open wallet, apart from `wallet`, which a balance refresh also runs under. */
  | 'replace'

/**
 * Sections whose failure is a passing note under a form or a list, so it clears itself after
 * `failureLifetime`. The rest stay, because the failure is all their screen has to say: a send's
 * is its outcome, without which the result screen goes back to "on its way"; a wallet that
 * failed to open is why onboarding is showing; and a recovery that could not be read is why Home
 * is locked.
 */
const expiringFailures = new Set<Section>([
  'join',
  'switching',
  'lnReceive',
  'ecashReceive',
  'deposit',
  'ecashReclaim',
])

/**
 * Sections whose contents belong to one federation, and are therefore meaningless the moment
 * another one is attached. `wallet` is SDK-scoped, so it survives a switch; `join` and
 * `switching` are written by the caller of `attach` immediately afterwards.
 */
const federationScoped: Section[] = [
  'lnReceive',
  'ecashReceive',
  'ecashSend',
  'lnPay',
  'deposit',
  'onchainSend',
  'activity',
  'ecashReclaim',
  'recovery',
]

/** How long a passing failure stays on screen; see `expiringFailures`. */
const failureLifetime = 30_000
/** How many rows one page of history asks for. */
const activityPageSize = 20
/** What a section's line reads while its action runs. */
const workingText = 'working…'

/** Everything the screens render. One immutable object, replaced on every change. */
interface DemoState {
  results: Partial<Record<Section, string>>
  /** Why each section's last action failed, if it did. */
  failures: Partial<Record<Section, string>>
  /**
   * Why a section stopped following its operation. Set when the subscription failed, not the
   * call that started the operation: the operation may still have completed.
   */
  watchFailures: Partial<Record<Section, string>>
  /** Sections whose action is running. */
  working: ReadonlySet<Section>

  seedWords: string[]
  /** Why the phrase stayed hidden: no passcode, or authentication declined. */
  seedFailure?: string

  balanceMsats?: bigint
  balanceFailure?: string
  federationName?: string
  federationId?: string
  /** The attached federation's invite code. A credential, so shown only on request. */
  federationInvite?: string
  federationNetwork?: Network
  /** Which rails the federation has. Screens show only these. */
  capabilities?: Capabilities
  /** The attached federation's status, kept live by the status subscription. */
  federationStatus?: FederationStatus
  /** Every federation this storage holds, running or not, in no particular order. */
  storedFederations: FederationInfo[]
  /** The federation the last switch was for; under way while `switching` is working. */
  switchTarget?: string
  /** The attached federation's seed recovery, while one is being followed. */
  recoveryState?: RecoveryState
  activityItems: ActivityItem[]
  /** Where the next page of history starts, or `undefined` at its end. */
  activityNext?: Cursor
  /**
   * Whether the history's failure is Load more's: the rows loaded stay current, and only the
   * next page is missing, which Load more fetches and a pull does not.
   */
  olderActivityFailed: boolean
  /** Why the background refresh of the newest page last failed, apart from a Load more's failure. */
  latestActivityFailed?: string

  // Inputs.
  restoreWords: string
  invite: string
  /** The last preview of `invite`. */
  invitePreview?: FederationPreview
  lnReceiveAmount: string
  lnReceiveDescription: string
  ecashNotes: string
  ecashSendAmount: string
  lnInvoice: string
  onchainAmount: string
  onchainAddress: string

  // Copyable results of the last run of each flow.
  lastInvoice?: string
  lastNotes?: NotesLike
  lastAddress?: string
  lnReceiveState?: LnReceiveState
  lnReceiveExpiresAt?: bigint
  /** The invoice's amount, which can differ from the one asked for. */
  lnReceiveInvoiceMsats?: bigint
  /** Whether the wallet has found a payment to `lastAddress` yet. */
  depositFound: boolean
  depositState?: OnchainReceiveState

  lnQuote?: LnQuoteLike
  onchainQuote?: OnchainQuoteLike
  ecashQuote?: EcashQuoteLike
  lnSendState?: LnSendState
  onchainSendState?: OnchainSendState
  ecashSendState?: EcashSendState

  /** Counts attaches, so a screen about the attached federation can tell it was replaced. */
  attachments: number
  isSendingEcash: boolean
  isPayingLightning: boolean
  isSendingOnchain: boolean
  /** Wallet opens, joins, recoveries and switches in flight: a count, as they can overlap. */
  attachesInFlight: number

  hasSdk: boolean
  hasFederation: boolean
  /** Whether Join recovers rather than joins plainly; see `recoversOnJoin` in storage. */
  recoversOnJoin: boolean
  /**
   * Set once Back up and Verify are behind a newly created wallet. Not persisted: a wallet
   * reopened later is `reopened`, not `created`, so the backup step is offered once. Kept here
   * rather than in the root view, because on Android the JS runtime, and so the open wallet,
   * outlives the activity: a relaunch after the back button remounts the root alone.
   */
  backedUp: boolean
  /**
   * Whether a replace or a switch is running. Cleared as it ends, before its sheet is told to
   * close: the sheet stays up for exactly this long, unlike for other attaches.
   */
  replacing: boolean
  /** When each wallet kept beside this one was kept, newest first, for Switch wallet. */
  keptWallets: number[]
  /**
   * What the previous version's wallet was kept as, when the launch found it beside this one and
   * waits for the owner to choose.
   */
  twoWallets?: number
  /** Whether those two have the same phrase, so one is an older copy: unknown if one won't open. */
  sameWallet?: boolean
  /** Whether a wallet kept earlier has, or may have, the previous version's phrase too. */
  previousKept?: boolean
  /**
   * Why a replace's old wallet could not be put back. While set, no wallet may be created or
   * restored: the next undo would delete it to put the old one back. Cleared as a launch starts.
   */
  replaceLeftOver?: string
  /** Why the stored wallet did not open. While set, the launch screen holds the app. */
  reopenFailure?: string
  /** How many opens of the stored wallet have failed in a row. Restore is offered from two. */
  reopenTries: number
  /** Whether Restore is up over a stored wallet that will not open. */
  restoringStuck: boolean
}

const initialState: DemoState = {
  results: {},
  failures: {},
  watchFailures: {},
  working: new Set(),
  seedWords: [],
  storedFederations: [],
  activityItems: [],
  olderActivityFailed: false,
  restoreWords: '',
  invite: testnetFederationCode,
  lnReceiveAmount: '5000',
  lnReceiveDescription: 'Coffee',
  ecashNotes: '',
  ecashSendAmount: '1000',
  lnInvoice: '',
  onchainAmount: '10000',
  onchainAddress: '',
  depositFound: false,
  attachments: 0,
  isSendingEcash: false,
  isPayingLightning: false,
  isSendingOnchain: false,
  attachesInFlight: 0,
  hasSdk: false,
  hasFederation: false,
  recoversOnJoin: true,
  backedUp: false,
  reopenTries: 0,
  restoringStuck: false,
  replacing: false,
  keptWallets: [],
}

/** The pull cursor every generated `…Updates` object has. */
interface Updates<T> {
  next(asyncOpts_?: { signal: AbortSignal }): Promise<T | undefined>
}

/** Frees a cursor once done with, as the SDK's `useUpdates` does, not whenever the collector runs. */
export function free(cursor: object | undefined) {
  ;(cursor as { uniffiDestroy?(): void } | undefined)?.uniffiDestroy?.()
}

const olderCopy =
  'A wallet used since has the same recovery phrase. This older copy could spend ecash twice, so it stays closed.'

/** A kept wallet to switch in with none open, and what to mark as older copies of it. */
interface StoredSwitch {
  kept: number
  olderCopies?: number[]
  markOld?: boolean
}

/** Only the owner can tell whether these kept wallets were used last. */
class MayBeOlderCopy extends Error {
  constructor(readonly kept: number[]) {
    super(
      'Another wallet on this device has, or may have, the same recovery phrase. Open this one only if you used it last: an older copy could spend ecash twice.',
    )
  }
}

// A relaunch ends the process, and its hold with it.
function stillClosing(): Error {
  return new Error(
    'the wallet is still closing. Try again in a moment, or close and reopen the app.',
  )
}

/** Why a replace's old wallet is not back in place, for the launch screen. */
function leftOverText(error: unknown): string {
  return `Couldn't put back the wallet a replace left behind: ${reason(error)}`
}

/** Joining the federation that is already attached and running. */
class AlreadyAttached extends Error {
  constructor() {
    super("You're already in this federation.")
  }
}

/**
 * Every SDK handle the screens hold, and one `run` helper that funnels each action's outcome,
 * including an SDK error, into one result line. Every SDK call takes an `AbortSignal`, so a
 * superseded run or a replaced watcher is cancelled, not only ignored when it returns.
 */
export class DemoModel {
  private state = initialState
  private listeners = new Set<() => void>()

  private session?: SdkSession
  private federation?: FederationLike
  private lastEcashSend?: EcashSendOperationLike

  private runs = new Map<Section, AbortController>()
  /** Which run of a section is the current one. */
  private runGenerations = new Map<Section, number>()
  /** One long-lived operation watcher per section. */
  private watchers = new Map<Section, AbortController>()
  private balanceWatch?: AbortController
  private statusWatch?: AbortController
  private activityRefresh?: AbortController
  /** Background refreshes landed, so a user load can tell one came in while it ran. */
  private activityRefreshes = 0
  /** Background refreshes failed, so a user load does not clear a failure newer than its page. */
  private activityRefreshFailures = 0
  private revealGeneration = 0
  private lastFederationId?: string

  // MARK: Store

  getState = (): DemoState => this.state
  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }
  private set(patch: Partial<DemoState>) {
    this.state = { ...this.state, ...patch }
    for (const listener of this.listeners) listener()
  }
  private setIn<K extends 'results' | 'failures' | 'watchFailures'>(
    key: K,
    section: Section,
    value: string | undefined,
  ) {
    const next = { ...this.state[key] }
    if (value === undefined) delete next[section]
    else next[section] = value
    this.set({ [key]: next } as Partial<DemoState>)
  }

  isWorking(section: Section): boolean {
    return this.state.working.has(section)
  }
  /** Whether a send on any rail is starting. Joining or reopening waits for it. */
  get isSending(): boolean {
    const s = this.state
    return s.isSendingEcash || s.isPayingLightning || s.isSendingOnchain
  }
  get isAttaching(): boolean {
    return this.state.attachesInFlight > 0
  }
  private attachStarted() {
    this.set({ attachesInFlight: this.state.attachesInFlight + 1 })
  }
  private attachEnded() {
    this.set({ attachesInFlight: this.state.attachesInFlight - 1 })
  }

  // MARK: Inputs

  /** Editing the code drops the preview taken of the previous one. */
  setInvite(invite: string) {
    if (invite === this.state.invite) return
    this.set({ invite, invitePreview: undefined })
  }
  setRestoreWords(restoreWords: string) {
    this.set({ restoreWords })
  }
  setLnReceive(patch: { amount?: string; description?: string }) {
    this.set({
      lnReceiveAmount: patch.amount ?? this.state.lnReceiveAmount,
      lnReceiveDescription:
        patch.description ?? this.state.lnReceiveDescription,
    })
  }
  setEcashNotes(ecashNotes: string) {
    this.set({ ecashNotes })
  }
  /** A quote is for the amount it was taken for, so editing it drops the quote. */
  setEcashSendAmount(ecashSendAmount: string) {
    if (ecashSendAmount === this.state.ecashSendAmount) return
    this.set({ ecashSendAmount, ecashQuote: undefined })
  }
  /** Editing the invoice invalidates a quote taken against the previous one. */
  setLnInvoice(lnInvoice: string) {
    if (lnInvoice === this.state.lnInvoice) return
    this.set({ lnInvoice, lnQuote: undefined })
  }
  setOnchain(patch: { amount?: string; address?: string }) {
    const amount = patch.amount ?? this.state.onchainAmount
    const address = patch.address ?? this.state.onchainAddress
    if (
      amount === this.state.onchainAmount &&
      address === this.state.onchainAddress
    )
      return
    this.set({
      onchainAmount: amount,
      onchainAddress: address,
      onchainQuote: undefined,
    })
  }

  // MARK: Wallet

  /**
   * Whether a wallet from an earlier launch is waiting to be reopened. Rejects when a wallet the
   * old example left in Documents could not be moved: going on would offer a new wallet, whose
   * directory then stops the move for good and leaves the old seed in iCloud backups. A replace
   * the last run was killed in the middle of is undone first, so the wallet it moved out is the
   * one found here, not a Welcome screen over an empty directory. A second call shares the
   * first.
   */
  start(): Promise<boolean> {
    this.starting ??= this.exclusive(() => this.launch()).finally(() => {
      this.starting = undefined
    })
    return this.starting
  }
  private starting?: Promise<boolean>

  /**
   * Runs `body` once every earlier one has ended. Whatever opens or moves wallet directories goes
   * through here (a launch, an open, a switch, a replace and its undo): an undo beside a switch
   * could take the old wallet, moved out midway, for a leftover. Not reentrant, so the helpers
   * these call are not wrapped.
   */
  private exclusive<T>(body: () => Promise<T>): Promise<T> {
    const turn = this.walletQueue.then(body)
    this.walletQueue = turn.catch(() => {})
    return turn
  }
  private walletQueue: Promise<unknown> = Promise.resolve()

  private async launch(): Promise<boolean> {
    // This launch decides now; an earlier one's failures are not current.
    this.set({
      replaceLeftOver: undefined,
      reopenFailure: undefined,
      restoringStuck: false,
    })
    try {
      if (await replaceInterrupted()) await this.ensureReleased()
      await undoReplace()
    } catch (error) {
      throw new Error(leftOverText(error))
    }
    await this.dropUnfinishedRestore()
    try {
      const twoWallets = await moveLegacyWallet()
      let sameWallet: boolean | undefined
      let previousKept = false
      if (twoWallets !== undefined) {
        const stored = await this.storedPhrase()
        const previous = await this.keptPhrase(twoWallets)
        if (stored && previous) sameWallet = stored === previous
        if (previous) {
          const others = await this.keptWith(previous, twoWallets)
          previousKept = others.matches.length + others.unopened.length > 0
        }
      }
      this.set({ twoWallets, sameWallet, previousKept })
      await this.showKept()
    } catch (error) {
      throw new Error(
        `Couldn't set up your wallet from the previous version: ${reason(error)}`,
      )
    }
    return hasStoredWallet()
  }

  /**
   * Opens the wallet the owner chose of the two the launch found, the other staying kept; the
   * launch then runs again.
   */
  async chooseWallet(legacy: boolean) {
    const kept = this.state.twoWallets
    if (kept === undefined) {
      await this.choosing
      return
    }
    this.set({ twoWallets: undefined })
    // A switch that fails leaves the choice pending: the next launch asks again.
    await this.switchStored(() => this.settleChoice(kept, legacy))
    await this.exclusive(walletChosen)
  }

  /**
   * What to switch in for the owner's choice, if anything. The wallet left out is marked as an older
   * copy if it has the same phrase as another one here, or could not be compared. So is a wallet
   * kept before with the previous version's phrase: which of those was used last is not known.
   */
  private async settleChoice(
    kept: number,
    legacy: boolean,
  ): Promise<StoredSwitch | undefined> {
    const stored = await this.storedPhrase()
    const previous = await this.keptPhrase(kept)
    const { matches, unopened } = previous
      ? await this.keptWith(previous, kept)
      : { matches: [], unopened: [] }
    // Only while the other choice would go through: refusing both would leave no way on.
    if (
      legacy ? stored && !previous : previous && !stored && matches.length === 0
    )
      throw new Error(
        "That wallet won't open now, so the two can't be compared. Try again, or choose the other one.",
      )
    const unsure = !stored || !previous || stored === previous
    // One kept earlier that will not open could not be compared either.
    const older = [...unopened, ...matches]
    if (legacy) return { kept, olderCopies: older, markOld: unsure }
    if (unsure || older.length > 0) older.push(kept)
    for (const copy of older) await markOlderCopy(copy)
    return undefined
  }

  /**
   * Opens the newest kept wallet that opens, but older copies, in place of the stored one that will
   * not, which is kept in its turn. Resolves whether it did; the launch then runs again. If only
   * the owner can tell which was used last, resolves those to `ask` about, and `chosen` opens one.
   */
  async openKeptWallet(
    chosen?: number,
  ): Promise<{ switched: boolean; ask?: number[] }> {
    try {
      const switched = await this.switchStored(async () => {
        if (chosen === undefined) return this.keptThatOpens()
        if (!(await this.openKept(chosen)))
          throw new Error("that wallet can't be opened now.")
        // The stored one may be a copy too, and was not used last.
        return { kept: chosen, markOld: true }
      })
      return { switched }
    } catch (error) {
      if (error instanceof MayBeOlderCopy)
        return { switched: false, ask: error.kept }
      if (this.state.replaceLeftOver === undefined)
        await this.failReopen(
          `Couldn't switch to the other wallet: ${describe(error)}`,
        )
      return { switched: false }
    }
  }

  /**
   * The newest kept wallet that opens and is no older copy. Throws `MayBeOlderCopy` with those that
   * may be, if there is no other: of each other, or of the stored wallet that will not open.
   */
  private async keptThatOpens(): Promise<StoredSwitch> {
    const marked = await olderCopies()
    const stored = await savedPhraseId()
    const unknown: number[] = []
    for (const kept of await keptWallets()) {
      const phrase = await this.keptPhrase(kept)
      if (!phrase) continue
      const age = await this.ageOf(kept, phrase, marked)
      if (age === 'older') continue
      const apart = stored ? phrase !== stored : !marked.includes(kept)
      if (age === 'unknown' || !apart) unknown.push(kept)
      else if (await this.openKept(kept)) return { kept }
    }
    if (unknown.length > 0) throw new MayBeOlderCopy(unknown)
    throw new Error('no other wallet on this device can be opened now.')
  }

  /**
   * Whether `kept`, with phrase hash `phrase`, is an older copy of another kept wallet: one that is
   * behind reuses the other's ecash note numbers and shows notes it has spent. Of the copies of a
   * phrase, the one not `marked` was used last; with all marked, or one that could not be compared,
   * it is unknown.
   */
  private async ageOf(
    kept: number,
    phrase: string,
    marked: number[],
  ): Promise<'latest' | 'older' | 'unknown'> {
    const unsure = marked.includes(kept)
    const { matches, unopened } = await this.keptWith(phrase, kept)
    if (matches.some((m) => !marked.includes(m) && (unsure || m > kept)))
      return 'older'
    return unsure && matches.length + unopened.length > 0 ? 'unknown' : 'latest'
  }

  /**
   * Switch wallet with none open, to the one `pick` resolves, if any. Resolves whether it switched:
   * not once a wallet has opened meanwhile. One that fails is undone at once, so the next launch finds
   * the old wallet in place. A second call shares the first, pick and all, which would otherwise
   * switch back.
   */
  private switchStored(
    pick: () => Promise<StoredSwitch | undefined>,
  ): Promise<boolean> {
    this.choosing ??= this.exclusive(async () => {
      if (this.session) return false
      const picked = await pick()
      if (!picked) return false
      const { kept, ...options } = picked
      try {
        await this.ensureReleased()
        await this.ensureKeptReleased(kept)
        await switchStored(kept, options)
        return true
      } catch (error) {
        await this.putBack()
        throw error
      }
    }).finally(() => {
      this.choosing = undefined
    })
    return this.choosing
  }
  private choosing?: Promise<boolean>

  /** Opens Restore over a stored wallet that will not open, from the launch screen. */
  startStuckRestore() {
    this.clearFailure('wallet')
    this.set({ restoringStuck: true })
  }
  /** Back to the launch screen, unless the restore is running. */
  cancelStuckRestore() {
    if (this.isAttaching) return
    this.clearFailure('wallet')
    this.set({ restoringStuck: false })
  }

  /**
   * Restores `words` in place of a stored wallet that will not open, as a replace does: the old
   * wallet is kept once the restored one opens, and put back if the restore fails. Resolves
   * whether a wallet is open.
   */
  async restoreStuckWallet(words: string[]): Promise<boolean> {
    if (this.starting || this.isAttaching) return false
    this.attachStarted()
    this.clearFailure('wallet')
    return this.exclusive(() => this.restoreOverStuck(words)).finally(() =>
      this.attachEnded(),
    )
  }

  private async restoreOverStuck(words: string[]): Promise<boolean> {
    try {
      // A mistyped phrase is refused before anything moves.
      Mnemonic.fromWords(words)
      // One that opens now is kept: only a wallet that still will not open is replaced.
      let session: SdkSession | undefined
      try {
        session = await this.openDataDir()
      } catch (error) {
        if (this.mayBeHeld(error)) throw stillClosing()
      }
      if (session) {
        try {
          await this.adoptOrClose(session, 'reopened')
          this.set({ restoringStuck: false, reopenFailure: undefined })
          return true
        } catch (error) {
          // It opens but will not set up: still replaced, unless its close left it held.
          if (this.releaseFailed) throw error
        }
      }
      // A kept wallet with this phrase opens instead of a second copy of it.
      const { kept, older } = await this.keptToOpen(phraseId(words))
      if (kept !== undefined) {
        try {
          await this.ensureKeptReleased(kept)
          await switchStored(kept)
        } catch (error) {
          await this.putBack()
          throw error
        }
        try {
          await this.adoptOrClose(await this.openDataDir(), 'reopened')
        } catch (error) {
          await this.failReopen(describe(error))
          return false
        }
        this.set({ restoringStuck: false, reopenFailure: undefined })
        return true
      }
      let restored: SdkSession | undefined
      try {
        const note = await beginReplace({
          olderCopies: older,
          markOld: true,
        })
        restored = await openSdk({
          dataDir: await prepareDataDir(),
          mnemonic: words,
        })
        await finishReplace(note)
      } catch (error) {
        if (restored) await this.release(restored).catch(() => {})
        await this.putBack()
        throw error
      }
      try {
        await this.adoptOrClose(restored, 'restored')
      } catch (error) {
        // The old wallet is kept; Try again reopens the restored one.
        await this.failReopen(describe(error))
        return false
      }
      this.set({ restoringStuck: false, reopenFailure: undefined })
      return true
    } catch (error) {
      this.fail('wallet', describe(error))
      return false
    }
  }

  /** The kept wallets as they are now, for the launch screen and Switch wallet. */
  private async showKept() {
    this.set({ keptWallets: await keptWallets() })
  }

  /**
   * Holds the launch screen on why the stored wallet did not open, counting the tries. The kept
   * wallets are read again, as `dropWallet` clears them.
   */
  private async failReopen(text: string) {
    await this.showKept()
    this.set({
      hasSdk: false,
      replacing: false,
      restoringStuck: false,
      reopenFailure: text,
      reopenTries: this.state.reopenTries + 1,
    })
  }

  /** `atLaunch`: reopening the stored wallet, so a failure holds the launch screen. */
  openWallet(atLaunch = false) {
    if (this.isSending || this.isAttaching || this.session) return
    this.attachStarted()
    this.run('wallet', (signal) =>
      this.exclusive(async () => {
        try {
          await this.dropUnfinishedRestore()
          const words = this.state.restoreWords.split(/\s+/).filter(Boolean)
          // Read before the open, which is what fills an empty directory.
          const origin: WalletOrigin =
            words.length > 0
              ? 'restored'
              : (await hasStoredWallet())
                ? 'reopened'
                : 'created'
          if (origin === 'created') {
            await setBackupPending(true)
            await forgetStoredPhrase()
          }
          if (origin === 'restored') await beginRestore()
          const session = words.length
            ? await openSdk({
                dataDir: await prepareDataDir(),
                mnemonic: words,
              })
            : await this.openDataDir()
          try {
            await finishRestore()
          } catch (error) {
            await this.release(session).catch(() => {})
            throw error
          }
          if (signal.aborted) {
            await this.release(session).catch(() => {})
            return 'superseded by a newer open'
          }
          await this.adoptOrClose(session, origin)
          return words.length
            ? `wallet restored from ${words.length} words`
            : 'wallet opened'
        } catch (error) {
          if (atLaunch) await this.failReopen(describe(error))
          throw error
        } finally {
          this.attachEnded()
        }
      }),
    )
  }

  /** `adopt`, closing the session if it fails: left open, it would hold the directory. */
  private async adoptOrClose(
    session: SdkSession,
    origin: WalletOrigin,
    inUse = false,
  ) {
    try {
      await this.adopt(session, origin, inUse)
      this.set({ reopenTries: 0 })
    } catch (error) {
      // Back to where the open started: the launch screen's state and typed words kept.
      const { reopenFailure, reopenTries, restoringStuck, restoreWords } =
        this.state
      this.dropWallet({
        reopenFailure,
        reopenTries,
        restoringStuck,
        restoreWords,
      })
      await this.release(session).catch(() => {})
      throw error
    }
  }

  /**
   * Makes an opened session the wallet: its origin, its statuses, and the federation used last.
   * `inUse`: the wallet just closed, reopened, whose backup was done or put off already.
   */
  private async adopt(
    session: SdkSession,
    origin: WalletOrigin,
    inUse = false,
  ) {
    // It opened, so no earlier session holds the directory any more.
    this.releaseFailed = false
    this.session = session
    this.lastFederationId = await readLastFederationId()
    await savePhraseId(phraseId(session.sdk.exportMnemonic().words()))
    // A restored phrase is known already; a marker left by an earlier wallet is not its own.
    if (origin === 'restored') await setBackupPending(false)
    this.set({
      keptWallets: await keptWallets(),
      backedUp:
        origin === 'reopened'
          ? inUse || !(await backupPending())
          : origin === 'restored',
      recoversOnJoin: await recoversOnJoin(origin),
    })
    this.followFederationStatuses(session.sdk)
    // Reattach to the federation used last. While that one is stored but not open, such as
    // quarantined, another stands in without being remembered in its place, and Federations
    // offers to reconnect it. Otherwise the stand-in takes over.
    const open = session.sdk.federations()
    const last = open.find((f) => f.id() === this.lastFederationId)
    const existing = last ?? open[0]
    if (existing) {
      const lastStored = this.state.storedFederations.some(
        (f) => f.id === this.lastFederationId,
      )
      this.attach(existing, last !== undefined || !lastStored)
      // A recovery interrupted by the last quit carries on in the SDK; follow it.
      if (
        this.state.federationStatus?.tag === FederationStatus_Tags.Recovering
      ) {
        this.followRecovery()
      }
    }
    // Last, so a step above that throws never shows the wallet's screens. The words are the
    // seed: once the SDK holds it, no copy stays in an input field.
    this.set({ hasSdk: true, restoreWords: '' })
  }

  /**
   * Replaces the open wallet with the one `words` belong to: for a phrase restored by
   * mistake, or a wallet created when an older one was meant. Nothing changes until the phrase
   * parses, differs from this wallet's own, and the device owner confirms, failing closed as the
   * recovery phrase does. The open wallet is then kept, for Switch wallet to open again, once the
   * restored one is open: a restore that fails puts it back and reopens it. Nothing is deleted, so
   * nothing unfinished is checked first. Resolves whether the new wallet is open.
   */
  async replaceWallet(words: string[]): Promise<boolean> {
    const session = this.session
    if (
      !session ||
      this.isSending ||
      this.isAttaching ||
      this.state.replacing
    ) {
      this.fail('replace', 'Something else is running. Try again once it ends.')
      return false
    }
    this.clearFailure('replace')
    // Locked from here, through the checks and the prompt as well as the swap: the sheet cannot be
    // closed on a replace that is still going to happen.
    this.set({ replacing: true })
    const refusal = await this.replaceRefusal(session, words)
    if (typeof refusal === 'string') {
      this.fail('replace', refusal)
      this.set({ replacing: false })
      return false
    }

    return new Promise<boolean>((resolve) => {
      this.attachStarted()
      this.run('replace', () =>
        this.exclusive(async () => {
          try {
            try {
              await this.closeWallet(session)
            } catch (error) {
              // Nothing has moved: the old wallet is reopened where it is, once it is free.
              await this.reopenInPlace()
              throw error
            }
            let restored: SdkSession | undefined
            try {
              const note = await beginReplace({ olderCopies: refusal })
              restored = await openSdk({
                dataDir: await prepareDataDir(),
                mnemonic: words,
              })
              await finishReplace(note)
            } catch (error) {
              // Any step: the old wallet comes back as it was, and the reason shows on the Replace
              // screen.
              if (restored) await this.release(restored).catch(() => {})
              if (await this.putBack()) await this.reopenInPlace()
              throw error
            }
            try {
              await this.adopt(restored, 'restored')
            } catch (error) {
              // Done: the old wallet is kept, and only opening the new one failed. The launch
              // screen shows why, and Try again reopens it.
              await this.closeWallet(restored).catch(() => {})
              await this.failReopen(describe(error))
              resolve(false)
              return 'wallet replaced, but the new one did not open'
            }
            resolve(true)
            return `wallet replaced from ${words.length} words`
          } catch (error) {
            resolve(false)
            throw error
          } finally {
            this.attachEnded()
            this.set({ replacing: false })
          }
        }),
      )
    })
  }

  /**
   * Opens kept wallet `kept` in place of the open one, which is kept in its turn. Nothing is
   * deleted, so nothing unfinished is checked first: it carries on once switched back to. Resolves
   * why it failed, if it did, and whether the owner may open it anyway, with `usedLast`.
   */
  async switchWallet(
    kept: number,
    usedLast = false,
  ): Promise<{ reason: string; mayOpen: boolean } | undefined> {
    const session = this.session
    if (!session || this.isSending || this.isAttaching || this.state.replacing)
      return {
        reason: 'Something else is running. Try again once it ends.',
        mayOpen: false,
      }
    this.set({ replacing: true })
    const leaving = phraseId(session.sdk.exportMnemonic().words())
    return new Promise((resolve) => {
      this.attachStarted()
      this.run('replace', () =>
        this.exclusive(async () => {
          try {
            // Before anything closes: a kept wallet still closing is not moved, nor an older copy
            // opened.
            await this.ensureKeptReleased(kept)
            const phrase = await this.keptPhrase(kept)
            if (!phrase)
              throw new Error(
                "That wallet can't be opened now. Try again later.",
              )
            const age =
              phrase === leaving
                ? 'older'
                : await this.ageOf(kept, phrase, await olderCopies())
            if (age === 'older') throw new Error(olderCopy)
            if (age === 'unknown' && !usedLast) throw new MayBeOlderCopy([kept])
            try {
              await this.closeWallet(session)
            } catch (error) {
              await this.reopenInPlace()
              throw error
            }
            let switched: SdkSession | undefined
            let keptAs: number
            try {
              const note = await beginReplace({ switchingTo: kept })
              await moveKeptIn(kept)
              switched = await this.openDataDir()
              keptAs = await finishReplace(note)
            } catch (error) {
              if (switched) await this.release(switched).catch(() => {})
              if (await this.putBack()) await this.reopenInPlace()
              throw error
            }
            try {
              await this.adopt(switched, 'reopened')
            } catch (error) {
              // Back to the wallet that was open: past Try again, the launch screen could only
              // offer to restore over this one. This one keeps its name, and so its age.
              await this.closeWallet(switched).catch(() => {})
              try {
                await this.ensureReleased()
                await switchStored(keptAs, { keptAs: kept })
              } catch {
                if (!(await this.putBack())) {
                  resolve({ reason: describe(error), mayOpen: false })
                  return 'wallet switched, but it did not open'
                }
              }
              await this.reopenInPlace()
              resolve({ reason: describe(error), mayOpen: false })
              return 'wallet switched back, as it did not open'
            }
            resolve(undefined)
            return 'wallet switched'
          } catch (error) {
            resolve({
              reason: describe(error),
              mayOpen: error instanceof MayBeOlderCopy,
            })
            throw error
          } finally {
            this.attachEnded()
            this.set({ replacing: false })
          }
        }),
      )
    })
  }

  /**
   * Of the kept wallets but `skip`, those with phrase hash `phrase` and those that would not open to
   * compare, each newest first.
   */
  private async keptWith(
    phrase: string,
    skip?: number,
  ): Promise<{ matches: number[]; unopened: number[] }> {
    const matches: number[] = []
    const unopened: number[] = []
    for (const kept of await keptWallets()) {
      if (kept === skip) continue
      const theirs = await this.keptPhrase(kept)
      if (theirs === undefined) unopened.push(kept)
      else if (theirs === phrase) matches.push(kept)
    }
    return { matches, unopened }
  }

  /**
   * The kept wallet with phrase hash `phrase` that opens in place of a second copy of it: the newest,
   * but not an older copy, nor one kept before a wallet that could not be compared, which may be a
   * newer copy. Else, for a restore of that phrase, the kept wallets that may be older copies of it.
   * `bySwitch`: Switch wallet would open it, so a marked one counts too, on the terms `switchWallet`
   * opens it.
   */
  private async keptToOpen(
    phrase: string,
    bySwitch = false,
  ): Promise<{ kept?: number; older: number[] }> {
    const marked = await olderCopies()
    const { matches, unopened } = await this.keptWith(phrase)
    const older = [...unopened, ...matches]
    const kept = matches[0]
    if (kept === undefined) return { older }
    const latest = marked.includes(kept)
      ? bySwitch && older.length === 1
      : !unopened.some((other) => other > kept && !marked.includes(other))
    return latest && (await this.openKept(kept))
      ? { kept, older: [] }
      : { older }
  }

  /**
   * The stored wallet's phrase hash, opening it only if none was saved. `undefined` if it will not
   * open; throws if it is still closing.
   */
  private async storedPhrase(): Promise<string | undefined> {
    const saved = await savedPhraseId()
    if (saved) return saved
    let probe: SdkSession
    try {
      probe = await this.openDataDir()
    } catch (error) {
      if (this.mayBeHeld(error)) throw stillClosing()
      return undefined
    }
    try {
      const phrase = phraseId(probe.sdk.exportMnemonic().words())
      await savePhraseId(phrase)
      return phrase
    } finally {
      await this.release(probe)
    }
  }

  /** Before anything takes what a restore cut short left for a wallet. */
  private async dropUnfinishedRestore() {
    if (!(await restoreInterrupted())) return
    await this.ensureReleased()
    await undoRestore()
  }

  /** Kept wallet `kept`'s phrase hash, opening it, as `openKept`, only if none was saved. */
  private async keptPhrase(kept: number): Promise<string | undefined> {
    return (await savedPhraseId(kept)) ?? this.openKept(kept)
  }

  /**
   * Opens and closes kept wallet `kept`: its phrase hash, or `undefined` if it will not open. Not
   * for an older copy, whose payments an open resumes. Opened without the phrase: given one, the SDK
   * writes it into a directory with no seed yet, making a copy. Throws if it is still closing.
   */
  private async openKept(kept: number): Promise<string | undefined> {
    let probe: SdkSession
    try {
      probe = await openSdk({ dataDir: keptPath(kept) })
    } catch (error) {
      if (
        this.heldKept.has(kept) ||
        sdkError(error)?.code === ErrorCode.StorageInUse
      )
        throw stillClosing()
      return undefined
    }
    try {
      const phrase = phraseId(probe.sdk.exportMnemonic().words())
      await savePhraseId(phrase, kept)
      return phrase
    } finally {
      await probe.close().then(
        () => this.heldKept.delete(kept),
        () => this.heldKept.add(kept),
      )
    }
  }

  /**
   * Kept wallets whose close after `openKept` failed: a save may still write there by path, so
   * none is moved until it opens and closes cleanly.
   */
  private heldKept = new Set<number>()

  /** Throws unless kept wallet `kept` is free to move. */
  private async ensureKeptReleased(kept: number) {
    if (!this.heldKept.has(kept)) return
    let probe: SdkSession
    try {
      probe = await openSdk({ dataDir: keptPath(kept) })
    } catch {
      throw stillClosing()
    }
    await probe.close().catch(() => {
      throw stillClosing()
    })
    this.heldKept.delete(kept)
  }

  /**
   * Why `words` may not replace the open wallet, or once the owner has confirmed, the kept wallets
   * they could not be compared with.
   */
  private async replaceRefusal(
    session: SdkSession,
    words: string[],
  ): Promise<string | number[]> {
    try {
      session.Mnemonic.fromWords(words)
      if (session.sdk.exportMnemonic().words().join(' ') === words.join(' '))
        return "That's this wallet's own recovery phrase."
    } catch (error) {
      return describe(error)
    }
    // Restored again, it would be a second copy of a kept wallet Switch wallet can open.
    let older: number[]
    try {
      const found = await this.exclusive(() =>
        this.keptToOpen(phraseId(words), true),
      )
      if (found.kept !== undefined)
        return 'That wallet is kept on this device. Open it with Switch wallet.'
      older = found.older
    } catch (error) {
      return describe(error)
    }
    const outcome = await authenticateOwner('Replace this wallet')
    if (outcome !== 'ok')
      return outcome === 'unavailable'
        ? 'Set a device passcode to replace the wallet.'
        : `The wallet stays as it is: ${outcome.declined}`
    // The prompt was up for a while: something may have started in the meantime.
    if (this.session !== session || this.isSending || this.isAttaching)
      return 'Something else started while you confirmed. Try again once it ends.'
    return older
  }

  /**
   * Undoes a replace cut short. One that cannot be undone holds the launch screen
   * (`replaceLeftOver`): onboarding would let a wallet be created that the next undo deletes.
   * Resolves whether it was undone.
   */
  private async putBack(): Promise<boolean> {
    try {
      await this.ensureReleased()
      await undoReplace()
      return true
    } catch (error) {
      this.set({
        hasSdk: false,
        replacing: false,
        restoringStuck: false,
        replaceLeftOver: leftOverText(error),
      })
      return false
    }
  }

  /** Reopens the wallet in `dataDir`. One that will not open holds the launch screen with why. */
  private async reopenInPlace() {
    try {
      await this.adoptOrClose(await this.openDataDir(), 'reopened', true)
    } catch (error) {
      await this.failReopen(describe(error))
    }
  }

  /**
   * Closes `session`. A failed close can leave a save running in the directory, which writes by
   * path: nothing may move a wallet directory until it is free.
   */
  private async release(session: SdkSession) {
    try {
      await session.close()
    } catch (error) {
      this.releaseFailed = true
      throw error
    }
  }
  /** Whether a close failed and may still hold `dataDir`. */
  private releaseFailed = false

  /**
   * Throws unless `dataDir` is free after a failed close. Only an open that closes cleanly proves
   * it: a failed one does not.
   */
  private async ensureReleased() {
    if (!this.releaseFailed) return
    let probe: SdkSession
    try {
      probe = await this.openDataDir()
    } catch {
      throw stillClosing()
    }
    await this.release(probe)
    this.releaseFailed = false
  }

  /**
   * Whether a failed open may be a failed close's hold. After one, any failure may be: some come
   * before the SDK checks the hold.
   */
  private mayBeHeld(error: unknown): boolean {
    return (
      this.releaseFailed || sdkError(error)?.code === ErrorCode.StorageInUse
    )
  }

  /** Opens `dataDir`, after a failed close waiting about eight seconds for it to come free. */
  private async openDataDir(): Promise<SdkSession> {
    for (let wait = 250; ; wait *= 2) {
      try {
        return await openSdk({ dataDir: await prepareDataDir() })
      } catch (error) {
        const busy = sdkError(error)?.code === ErrorCode.StorageInUse
        if (!this.releaseFailed || !busy || wait > 4000) throw error
        await new Promise((resolve) => setTimeout(resolve, wait))
      }
    }
  }

  /** Drops the open wallet and closes it, its screens kept up behind the Replace sheet. */
  private async closeWallet(session: SdkSession) {
    this.dropWallet({ hasSdk: true, backedUp: true, replacing: true })
    await this.release(session)
  }

  /**
   * Stops everything that reads the open wallet and forgets its federation and the state shown
   * for it, all but `keep`.
   */
  private dropWallet(keep: Partial<DemoState>) {
    for (const section of federationScoped) this.stopRun(section)
    for (const controller of this.watchers.values()) controller.abort()
    this.watchers.clear()
    this.balanceWatch?.abort()
    this.statusWatch?.abort()
    this.activityRefresh?.abort()
    this.session = undefined
    this.federation = undefined
    this.lastEcashSend = undefined
    const {
      results,
      failures,
      working,
      attachesInFlight,
      attachments,
      ecashNotes,
    } = this.state
    // `set` merges, and `initialState` leaves the optional fields out: each is cleared by name, or
    // the old wallet's federation, its invite code among them, would outlive it.
    const cleared = Object.fromEntries(
      Object.keys(this.state).map((key) => [key, undefined]),
    ) as Partial<DemoState>
    // Only the replace's own lines carry over: the rest were about the wallet being closed.
    const own = <T>(lines: Partial<Record<Section, T>>) =>
      lines.replace === undefined ? {} : { replace: lines.replace }
    this.set({
      ...cleared,
      ...initialState,
      results: own(results),
      failures: own(failures),
      working,
      attachesInFlight,
      // Screens about the federation that was attached see it is gone.
      attachments: attachments + 1,
      // Not the wallet's: notes pasted and not redeemed may have no other copy.
      ecashNotes,
      ...keep,
    })
  }

  /**
   * Shows the recovery phrase after device-owner authentication: Face ID or Touch ID, falling
   * back to the passcode. Hiding it needs nothing. It fails closed: a device with no passcode
   * cannot authenticate the owner, so it never shows the phrase.
   */
  toggleSeed() {
    if (this.state.seedWords.length > 0) {
      this.hideSeed()
      return
    }
    if (!this.session) return
    // A new attempt, so an earlier one's prompt or failure timer stands down.
    const generation = ++this.revealGeneration
    this.set({ seedFailure: undefined })
    authenticateOwner("Show the wallet's recovery phrase").then((outcome) => {
      if (outcome !== 'ok') {
        this.failSeed(
          outcome === 'unavailable'
            ? 'set a device passcode to view the seed'
            : `seed stays hidden: ${outcome.declined}`,
          generation,
        )
        return
      }
      // Hidden while the prompt was up: the phrase must not appear behind that.
      if (generation !== this.revealGeneration || !this.session) return
      this.set({ seedWords: this.session.sdk.exportMnemonic().words() })
    })
  }

  private failSeed(reasonText: string, generation: number) {
    if (generation !== this.revealGeneration) return
    this.set({ seedFailure: reasonText })
    this.expire(
      () =>
        this.revealGeneration === generation &&
        this.state.seedFailure === reasonText,
      () => this.set({ seedFailure: undefined }),
    )
  }

  /** Verify is done for the wallet just created: the next launch no longer asks. */
  async finishBackup() {
    // A failed write only asks again at the next launch.
    await setBackupPending(false)
    this.set({ backedUp: true })
  }

  /** The owner put the backup off: the wallet opens, and the next launch asks again. */
  deferBackup() {
    this.set({ backedUp: true })
  }

  /** Hides the phrase, and drops a reveal still waiting on authentication. */
  hideSeed() {
    this.revealGeneration += 1
    this.set({ seedWords: [], seedFailure: undefined })
  }

  // MARK: Federations

  preview() {
    if (this.state.isSendingEcash || this.isWorking('join')) return
    this.run('join', async (signal) => {
      const sdk = this.session?.sdk
      if (!sdk) return 'open the wallet first'
      const invite = this.state.invite.trim()
      const preview = await sdk.preview(InviteCode.parse(invite), { signal })
      if (signal.aborted || invite !== this.state.invite.trim()) {
        return 'superseded by a newer preview'
      }
      this.set({ invitePreview: preview })
      return `Previewed ${preview.id}`
    })
  }

  /**
   * The pasted invite, unless it is for the federation attached and running: reattaching that
   * would change nothing, and Join would close without a word.
   */
  private inviteToAttach(): InviteCodeLike {
    const code = InviteCode.parse(this.state.invite.trim())
    if (
      code.federationId() === this.state.federationId &&
      this.state.federationStatus?.tag === FederationStatus_Tags.Running
    ) {
      throw new AlreadyAttached()
    }
    return code
  }

  /** Joins the pasted federation, or reattaches if this storage already joined it. */
  join(): boolean {
    if (this.isSending || this.isAttaching || this.isWorking('join'))
      return false
    this.attachStarted()
    this.run('join', async (signal) => {
      try {
        const sdk = this.session?.sdk
        if (!sdk) return 'open the wallet first'
        const code = this.inviteToAttach()
        let joined: FederationLike
        let verb = 'Joined'
        try {
          joined = await sdk.join(code, { signal })
        } catch (error) {
          if (sdkError(error)?.code !== ErrorCode.AlreadyJoined) throw error
          // `reopenFederation` returns the live handle of an open federation, and brings back
          // a quarantined or closed one.
          joined = await sdk.reopenFederation(code.federationId(), { signal })
          verb = 'Already joined, reattached to'
        }
        if (signal.aborted) return 'superseded by a newer join'
        this.attach(joined)
        if (
          this.state.federationStatus?.tag === FederationStatus_Tags.Recovering
        ) {
          this.followRecovery()
        }
        return `${verb} ${joined.id()}`
      } finally {
        this.attachEnded()
      }
    })
    return true
  }

  /**
   * Joins with a seed-recovery rescan instead of a plain join: the path for a restored seed that
   * already holds funds here. Spends and receives are refused until the rescan completes.
   */
  recover(): boolean {
    if (this.isSending || this.isAttaching || this.isWorking('join'))
      return false
    this.attachStarted()
    this.run('join', async (signal) => {
      try {
        const sdk = this.session?.sdk
        if (!sdk) return 'open the wallet first'
        const code = this.inviteToAttach()
        let recovery
        try {
          recovery = await sdk.recover(code, { signal })
        } catch (error) {
          if (sdkError(error)?.code !== ErrorCode.AlreadyJoined) throw error
          // Joined already: switch back to it, as `join` does, and follow its recovery.
          const existing = await sdk.reopenFederation(code.federationId(), {
            signal,
          })
          if (signal.aborted) return 'superseded by a newer join'
          this.attach(existing)
          this.followRecovery()
          return `Already joined, reattached to ${existing.id()}`
        }
        if (signal.aborted) return 'superseded by a newer join'
        this.attach(recovery.federation)
        // The watcher's first update is the current state, so no separate read.
        this.watch('recovery', recovery.progress.updates(), (state) =>
          this.recoveryProgressed(state),
        )
        return `Recovering ${recovery.federation.id()}`
      } finally {
        this.attachEnded()
      }
    })
    return true
  }

  /**
   * Attaches another federation this storage holds. `reopenFederation` returns the live handle
   * of an open federation, and brings back a closed or quarantined one without its invite code.
   */
  switchFederation(id: string): boolean {
    const sdk = this.session?.sdk
    if (this.isSending || this.isAttaching || !sdk) return false
    this.set({ switchTarget: id })
    this.attachStarted()
    this.run('switching', async (signal) => {
      try {
        const reopened = await sdk.reopenFederation(id, { signal })
        if (signal.aborted) return 'superseded by a newer switch'
        this.attach(reopened)
        if (
          this.state.federationStatus?.tag === FederationStatus_Tags.Recovering
        ) {
          this.followRecovery()
        }
        return `switched to ${reopened.id()}`
      } finally {
        this.attachEnded()
      }
    })
    return true
  }

  // MARK: Lightning in

  lnReceive() {
    if (this.isWorking('lnReceive')) return
    this.run('lnReceive', async (signal) => {
      const lightning = this.federation?.lightning()
      if (!lightning) return 'this federation has no lightning module'
      const msats = parseAmount(this.state.lnReceiveAmount)
      if (msats === undefined) return 'enter an amount in msats'
      const receive = await lightning.receive(
        msats,
        this.state.lnReceiveDescription,
        { signal },
      )
      if (signal.aborted) return 'superseded by a newer request'
      // Before the state below is reset, and not before the invoice exists, so a request that
      // fails leaves the previous one followed.
      this.stopWatching('lnReceive')
      this.set({
        lastInvoice: receive.invoice,
        lnReceiveState: undefined,
        lnReceiveInvoiceMsats: undefined,
        lnReceiveExpiresAt: undefined,
      })
      // The invoice is already usable without these, which only describe it.
      const details = await receive.operation
        .details({ signal })
        .catch(() => undefined)
      if (signal.aborted) return 'superseded by a newer request'
      this.set({
        lnReceiveExpiresAt: details?.expiresAt,
        lnReceiveInvoiceMsats: details?.invoiceAmount,
      })
      this.watch('lnReceive', receive.operation.updates(), (state) =>
        this.set({ lnReceiveState: state }),
      )
      return `Invoice:\n${receive.invoice}`
    })
  }

  // MARK: Ecash

  ecashReceive() {
    if (this.isWorking('ecashReceive')) return
    // No signal: an attach drops this run's result, but notes already handed to the federation
    // may still be redeemed, and once they are, the field must clear.
    this.run('ecashReceive', async () => {
      const ecash = this.federation?.ecash()
      if (!ecash) return 'this federation has no mint module'
      const text = this.state.ecashNotes.trim()
      if (!text) return 'paste ecash notes first'
      const notes = Notes.parse(text)
      const operation = await ecash.receive(notes)
      const state = await operation.awaitFinal()
      let outcome: string
      switch (state.tag) {
        case EcashReceiveState_Tags.Done:
          // Spent now, so cleared, but only if the field still holds them: it stays editable while
          // they redeem, and newer notes were not spent. The same text is the same notes, spent
          // even if another federation was attached since.
          if (this.state.ecashNotes.trim() === text)
            this.set({ ecashNotes: '' })
          outcome = `Redeemed ${formatMsats(notes.value())}`
          break
        case EcashReceiveState_Tags.Failed:
          outcome = `Not redeemed: ${(state.inner as { reason: string }).reason}`
          break
        default:
          outcome = `Ended in ${state.tag}`
      }
      return `${outcome}\n\noperation ${operation.id()}`
    })
  }

  ecashQuoteAmount() {
    if (this.isWorking('ecashSend')) return
    this.set({ ecashQuote: undefined })
    this.run('ecashSend', async (signal) => {
      const ecash = this.federation?.ecash()
      if (!ecash) return 'this federation has no mint module'
      const msats = parseAmount(this.state.ecashSendAmount)
      if (msats === undefined) return 'enter an amount in msats'
      const quote = await ecash.quote(msats, { signal })
      if (signal.aborted) return 'superseded by a newer quote'
      if (msats !== parseAmount(this.state.ecashSendAmount)) {
        return 'the amount changed while quoting, so quote again'
      }
      this.set({ ecashQuote: quote })
      return 'quoted'
    })
  }

  /**
   * Sends ecash, from the held quote when there is one. Refused while a send is committing:
   * this rail quotes and sends in one block, so two taps would be two real spends.
   */
  ecashSend(): boolean {
    if (this.state.isSendingEcash || this.isAttaching) return false
    const held = this.state.ecashQuote
    this.stopWatching('ecashSend')
    this.lastEcashSend = undefined
    this.set({
      isSendingEcash: true,
      ecashQuote: undefined,
      ecashSendState: undefined,
      lastNotes: undefined,
    })
    this.run('ecashSend', async (signal) => {
      try {
        const ecash = this.federation?.ecash()
        if (!ecash) return 'this federation has no mint module'
        const msats = parseAmount(this.state.ecashSendAmount)
        if (msats === undefined) return 'enter an amount in msats'
        const quote = held ?? (await ecash.quote(msats, { signal }))
        // Checked before anything commits: a switch during the quote must not spend from the
        // federation the user has just left.
        if (signal.aborted) return 'federation changed, so quote again'
        // No signal from here on: the send commits, and its notes are the only record of where
        // that value went. Dropping them because the run was superseded loses funds outright.
        const sent = await ecash.send(quote)
        this.lastEcashSend = sent.operation
        this.set({ lastNotes: sent.notes })
        this.watch('ecashSend', sent.operation.updates(), (state) =>
          this.set({ ecashSendState: state }),
        )
        return `notes ${formatMsats(quote.notesValue())} + fee ${formatMsats(quote.fee())}`
      } finally {
        this.set({ isSendingEcash: false })
      }
    })
    return true
  }

  /** Asks to take the last ecash send back. A request, not a guarantee. */
  reclaimEcash() {
    const operation = this.lastEcashSend
    if (this.isWorking('ecashReclaim') || !operation) return
    this.run('ecashReclaim', async (signal) => {
      await operation.requestCancel({ signal })
      return 'reclaim requested'
    })
  }

  // MARK: Lightning out

  lnQuoteInvoice() {
    if (this.isWorking('lnPay')) return
    this.set({ lnQuote: undefined })
    this.run('lnPay', async (signal) => {
      const lightning = this.federation?.lightning()
      if (!lightning) return 'this federation has no lightning module'
      const invoice = this.state.lnInvoice.trim()
      if (!invoice) return 'paste an invoice first'
      const quote = await lightning.quote(invoice, { signal })
      if (signal.aborted) return 'superseded by a newer quote'
      if (invoice !== this.state.lnInvoice.trim()) {
        return 'the invoice changed while quoting, so quote again'
      }
      this.set({ lnQuote: quote })
      return 'quoted'
    })
  }

  lnPay(): boolean {
    const quote = this.state.lnQuote
    const lightning = this.federation?.lightning()
    if (this.isAttaching || !quote || !lightning) return false
    this.stopWatching('lnPay')
    this.set({
      lnQuote: undefined,
      isPayingLightning: true,
      lnInvoice: '',
      lnSendState: undefined,
    })
    this.run('lnPay', async () => {
      try {
        // No signal: once submitted the payment is under way, and its operation is how it is
        // followed.
        const operation = await lightning.send(quote)
        this.watch('lnPay', operation.updates(), (state) =>
          this.set({ lnSendState: state }),
        )
        return `operation ${operation.id()}`
      } finally {
        this.set({ isPayingLightning: false })
      }
    })
    return true
  }

  // MARK: On-chain

  /**
   * Shows a deposit address, then follows the first deposit found to it. The subscription is
   * opened before the address is requested: it yields only deposits found after it opened.
   */
  deposit() {
    if (this.isWorking('deposit')) return
    this.run('deposit', async (signal) => {
      const onchain = this.federation?.onchain()
      if (!onchain) return 'this federation has no wallet module'
      const deposits = await onchain.deposits({ signal })
      let address: string
      try {
        address = await onchain.receive({ signal })
      } catch (error) {
        free(deposits)
        throw error
      }
      if (signal.aborted) {
        free(deposits)
        return 'superseded by a newer request'
      }
      // Stopped only now, so a request that fails leaves the address on screen still followed.
      this.stopWatching('deposit')
      this.set({
        lastAddress: address,
        depositFound: false,
        depositState: undefined,
      })
      this.watchNextDeposit(deposits, address)
      return `Send bitcoin to:\n${address}`
    })
  }

  onchainQuoteAddress() {
    if (this.isWorking('onchainSend')) return
    this.set({ onchainQuote: undefined })
    this.run('onchainSend', async (signal) => {
      const onchain = this.federation?.onchain()
      if (!onchain) return 'this federation has no wallet module'
      const sats = parseAmount(this.state.onchainAmount)
      if (sats === undefined) return 'enter an amount in sats'
      const address = this.state.onchainAddress.trim()
      if (!address) return 'enter a destination address'
      const quote = await onchain.quote(address, sats, { signal })
      if (signal.aborted) return 'superseded by a newer quote'
      if (
        address !== this.state.onchainAddress.trim() ||
        sats !== parseAmount(this.state.onchainAmount)
      ) {
        return 'the destination changed while quoting, so quote again'
      }
      this.set({ onchainQuote: quote })
      return 'quoted'
    })
  }

  onchainSend(): boolean {
    const quote = this.state.onchainQuote
    const onchain = this.federation?.onchain()
    if (this.isAttaching || !quote || !onchain) return false
    this.stopWatching('onchainSend')
    this.set({
      onchainQuote: undefined,
      isSendingOnchain: true,
      onchainSendState: undefined,
    })
    this.run('onchainSend', async () => {
      try {
        const operation = await onchain.send(quote)
        this.watch('onchainSend', operation.updates(), (state) =>
          this.set({ onchainSendState: state }),
        )
        return `operation ${operation.id()}`
      } finally {
        this.set({ isSendingOnchain: false })
      }
    })
    return true
  }

  /** Drops every held quote: the user declined it, so nothing may execute it. */
  discardQuotes() {
    this.set({
      lnQuote: undefined,
      onchainQuote: undefined,
      ecashQuote: undefined,
    })
  }

  // MARK: Recovery

  /**
   * Follows the attached federation's recovery again: the attempt that is running, or a new one
   * if the last attempt stopped. Because of the second case, the recovery screen opens with
   * `followRecovery` and leaves this to the user's tap.
   */
  resumeRecovery() {
    const sdk = this.session?.sdk
    const id = this.state.federationId
    if (this.isWorking('recovery') || !sdk || !id) return
    this.run('recovery', async (signal) => {
      const handle = await sdk.resumeRecovery(id, { signal })
      if (signal.aborted) return 'superseded by a newer resume'
      this.watch('recovery', handle.progress.updates(), (state) =>
        this.recoveryProgressed(state),
      )
      return `recovery ${handle.progress.id()}`
    })
  }

  /**
   * Reads where the recovery stands without starting anything, and follows it only if it is
   * running. A stopped attempt is left stopped: resuming it starts a new attempt, which is the
   * user's call, not the screen's.
   */
  followRecovery() {
    const sdk = this.session?.sdk
    const id = this.state.federationId
    if (!sdk || !id) return
    sdk.recoveryStatus(id).then(
      (state) => {
        if (this.state.federationId !== id || !state || this.followingRecovery)
          return
        this.recoveryProgressed(state)
        if (state.tag === RecoveryState_Tags.Running) this.resumeRecovery()
      },
      (error) => {
        if (this.state.federationId === id) {
          this.fail('recovery', `couldn't read the recovery: ${reason(error)}`)
        }
      },
    )
  }

  /** Something is already following the recovery, or about to. */
  private get followingRecovery(): boolean {
    if (this.isWorking('recovery')) return true
    if (!this.watchers.has('recovery') || this.state.watchFailures.recovery)
      return false
    const tag = this.state.recoveryState?.tag
    return tag === undefined || tag === RecoveryState_Tags.Running
  }

  /** A completed recovery also moved the federation's status on, so that is read with it. */
  private recoveryProgressed(state: RecoveryState) {
    this.set({ recoveryState: state })
    const id = this.state.federationId
    if (state.tag === RecoveryState_Tags.Done && this.session && id) {
      this.set({ federationStatus: statusOf(this.session.sdk, id) })
    }
  }

  // MARK: Activity

  /** One operation of the attached federation, for a screen that follows it. */
  operation(id: string) {
    return this.federation?.operation(id)
  }

  // `olderActivityFailed` changes only as a load ends: the failure stays on screen while the next
  // load runs (`useHistoryFailure`), and its text must keep saying which load it was.
  activity() {
    // This load supersedes a background refresh: one that ended later would undo its result.
    this.activityRefresh?.abort()
    this.run('activity', async (signal) => {
      const federation = this.federation
      if (!federation) return 'join a federation first'
      const refreshes = this.activityRefreshes
      const refreshFailures = this.activityRefreshFailures
      let page: Awaited<ReturnType<typeof federation.activity>>
      try {
        page = await federation.activity(undefined, activityPageSize, {
          signal,
        })
      } catch (error) {
        if (!signal.aborted) this.set({ olderActivityFailed: false })
        throw error
      }
      if (signal.aborted) return 'superseded by a newer load'
      // A refresh that started during this load and landed first holds a newer page.
      if (this.activityRefreshes === refreshes)
        this.set({ activityItems: page.items, activityNext: page.next })
      this.set({ olderActivityFailed: false })
      if (this.activityRefreshFailures === refreshFailures)
        this.set({ latestActivityFailed: undefined })
      return page.items.length
        ? `loaded ${page.items.length}`
        : 'no activity yet'
    })
  }

  moreActivity() {
    const cursor = this.state.activityNext
    if (cursor === undefined) return
    this.run('activity', async (signal) => {
      const federation = this.federation
      if (!federation) return 'join a federation first'
      let page: Awaited<ReturnType<typeof federation.activity>>
      try {
        page = await federation.activity(cursor, activityPageSize, { signal })
      } catch (error) {
        if (!signal.aborted) this.set({ olderActivityFailed: true })
        throw error
      }
      if (signal.aborted || cursor !== this.state.activityNext)
        return 'superseded by a newer load'
      this.set({
        activityItems: [...this.state.activityItems, ...page.items],
        activityNext: page.next,
        olderActivityFailed: false,
      })
      return `loaded ${page.items.length} more`
    })
  }

  /** Refreshes the newest page in the background, on returning to a screen that shows history. */
  refreshActivity() {
    this.refreshRecentActivity()
  }

  /**
   * Reloads the newest page when the balance moves or a screen reopens, since the SDK has no
   * activity stream. It merges with the rows already loaded, or replaces them. Its failure stays
   * apart from a user load's, so the two never hide each other.
   */
  private refreshRecentActivity() {
    const federation = this.federation
    if (!federation) return
    this.activityRefresh?.abort()
    const controller = new AbortController()
    this.activityRefresh = controller
    federation
      .activity(undefined, activityPageSize, { signal: controller.signal })
      .then((page) => {
        if (controller.signal.aborted || this.federation !== federation) return
        this.activityRefreshes++
        const fresh = new Set(page.items.map((item) => item.operationId))
        const items = this.state.activityItems
        const merged =
          page.next !== undefined &&
          items.some((item) => fresh.has(item.operationId))
        this.set({ latestActivityFailed: undefined })
        // Leave a user load's own failure alone; otherwise a fresh page clears a stale one, and a
        // whole-history page clears the Load more flag too.
        if (!this.state.working.has('activity')) {
          if (page.next === undefined) this.set({ olderActivityFailed: false })
          if (!this.state.olderActivityFailed) this.clearFailure('activity')
        }
        if (page.next === undefined) {
          this.set({ activityItems: page.items, activityNext: undefined })
        } else if (merged) {
          this.set({
            activityItems: [
              ...page.items,
              ...items.filter((i) => !fresh.has(i.operationId)),
            ],
          })
        } else {
          this.set({ activityItems: page.items, activityNext: page.next })
        }
      })
      .catch((error) => {
        if (
          controller.signal.aborted ||
          isAbort(error) ||
          this.federation !== federation
        )
          return
        this.activityRefreshFailures++
        this.set({ latestActivityFailed: describe(error) })
      })
  }

  // MARK: Attaching

  /**
   * Makes `joined` the current federation and follows its balance. `remember` makes it the one
   * a relaunch comes back to.
   */
  private attach(joined: FederationLike, remember = true) {
    if (remember) {
      this.lastFederationId = joined.id()
      writeLastFederationId(joined.id())
    }
    this.federation = joined
    this.balanceWatch?.abort()
    // Every open watcher belongs to the federation being replaced.
    for (const controller of this.watchers.values()) controller.abort()
    this.watchers.clear()
    this.activityRefresh?.abort()
    this.lastEcashSend = undefined

    const results = { ...this.state.results }
    const failures = { ...this.state.failures }
    // Cancelling is what stops an action still in flight against the federation being replaced
    // from repopulating these on its way out. `federationScoped` excludes `join`, `wallet` and
    // `switching`: `attach` runs inside one of those.
    for (const section of federationScoped) {
      this.stopRun(section)
      delete results[section]
      delete failures[section]
    }

    this.set({
      attachments: this.state.attachments + 1,
      hasFederation: true,
      lnQuote: undefined,
      onchainQuote: undefined,
      ecashQuote: undefined,
      lnSendState: undefined,
      onchainSendState: undefined,
      ecashSendState: undefined,
      recoveryState: undefined,
      balanceMsats: undefined,
      balanceFailure: undefined,
      // Read synchronously, so these always describe the federation this call attached.
      federationName: joined.name(),
      federationId: joined.id(),
      federationInvite: joined.inviteCode().display(),
      federationNetwork: joined.network(),
      capabilities: joined.capabilities(),
      federationStatus: this.session
        ? statusOf(this.session.sdk, joined.id())
        : undefined,
      activityItems: [],
      activityNext: undefined,
      olderActivityFailed: false,
      latestActivityFailed: undefined,
      // All of this names values from the federation being replaced. `lastNotes` matters most:
      // ecash is a bearer token, and those notes are drawn on a different mint.
      lastInvoice: undefined,
      lastNotes: undefined,
      lastAddress: undefined,
      lnReceiveState: undefined,
      lnReceiveExpiresAt: undefined,
      lnReceiveInvoiceMsats: undefined,
      depositFound: false,
      depositState: undefined,
      watchFailures: {},
      results,
      failures,
    })
    this.followBalance(joined)
  }

  /**
   * Keeps `storedFederations` and `federationStatus` live for the life of `sdk`. Each update, a
   * join included, is the cue to read the whole list again: `storedFederations()` is in-memory
   * and synchronous, and a list read whole cannot keep a federation whose `forgotten` update was
   * missed while resubscribing or catching up.
   */
  private followFederationStatuses(sdk: SdkLike) {
    this.statusWatch?.abort()
    const controller = new AbortController()
    this.statusWatch = controller
    this.set({ storedFederations: sdk.storedFederations() })
    ;(async () => {
      while (!controller.signal.aborted) {
        const updates = sdk.federationStatusUpdates()
        try {
          for (;;) {
            const info = await updates.next({ signal: controller.signal })
            if (controller.signal.aborted) return
            const list = sdk.storedFederations()
            if (!sameList(list, this.state.storedFederations))
              this.set({ storedFederations: list })
            if (info.id === this.state.federationId) {
              // From the list read now rather than from `info`: an update sent before a reopen
              // can arrive after it. `info` only for an id the list no longer holds.
              this.set({
                federationStatus:
                  list.find((f) => f.id === info.id)?.status ?? info.status,
              })
            }
          }
        } catch (error) {
          if (controller.signal.aborted || isAbort(error)) return
          // The instance has shut down: the last statuses known are the ones worth keeping.
          if (sdkError(error)?.code === ErrorCode.FederationClosed) return
          // A storage or internal failure. A new subscription replays every federation's state.
          await new Promise<void>((resolve) => setTimeout(resolve, 5000))
        } finally {
          free(updates)
        }
      }
    })()
  }

  /**
   * Keeps `balanceMsats` live from `joined`'s balance updates. A failure leaves the last amount
   * in place and says so in `balanceFailure`.
   */
  private followBalance(joined: FederationLike) {
    this.balanceWatch?.abort()
    const controller = new AbortController()
    this.balanceWatch = controller
    const { signal } = controller
    ;(async () => {
      let updates: Updates<bigint> | undefined
      try {
        const initial = await joined.balance({ signal })
        if (signal.aborted) return
        this.set({ balanceMsats: initial, balanceFailure: undefined })
        updates = joined.balanceUpdates()
        for (;;) {
          const next = await updates.next({ signal })
          if (signal.aborted) return
          this.set({ balanceMsats: next })
          this.refreshRecentActivity()
        }
      } catch (error) {
        if (signal.aborted || isAbort(error)) return
        this.set({ balanceFailure: reason(error) })
      } finally {
        free(updates)
      }
    })()
  }

  /** Reads the balance again, and restarts a balance subscription that had failed. */
  refreshBalance() {
    this.run('wallet', async (signal) => {
      const federation = this.federation
      if (!federation) return 'join a federation first'
      const amount = await federation.balance({ signal })
      if (signal.aborted || this.federation !== federation)
        return 'federation changed, so refresh again'
      this.set({ balanceMsats: amount })
      if (this.state.balanceFailure) this.followBalance(federation)
      return 'balance refreshed'
    })
  }

  // MARK: Runs and watchers

  private fail(section: Section, reasonText: string) {
    this.setIn('results', section, reasonText)
    this.setIn('failures', section, reasonText)
    if (!expiringFailures.has(section)) return
    // Not once another run has started, or another failure replaced this one.
    const generation = this.runGenerations.get(section) ?? 0
    this.expire(
      () =>
        (this.runGenerations.get(section) ?? 0) === generation &&
        this.state.failures[section] === reasonText,
      () => {
        this.setIn('failures', section, undefined)
        if (this.state.results[section] === reasonText)
          this.setIn('results', section, undefined)
      },
    )
  }

  /** Runs `clear` after `failureLifetime`, if `current` says it is still the one on screen. */
  private expire(current: () => boolean, clear: () => void) {
    setTimeout(() => {
      if (current()) clear()
    }, failureLifetime)
  }

  /** Drops a section's failure now, for a screen starting a new visit. */
  clearFailure(section: Section) {
    this.setIn('failures', section, undefined)
  }

  private stopRun(section: Section) {
    this.runs.get(section)?.abort()
    this.runs.delete(section)
    this.runGenerations.set(
      section,
      (this.runGenerations.get(section) ?? 0) + 1,
    )
    if (this.state.working.has(section)) {
      const working = new Set(this.state.working)
      working.delete(section)
      this.set({ working })
    }
  }

  /**
   * Runs `block` as `section`'s action, cancelling the section's previous run. The block reads
   * `signal.aborted` after every await: it guards the writes a block makes on its way, which the
   * result-text check below cannot.
   */
  private run(
    section: Section,
    block: (signal: AbortSignal) => Promise<string>,
  ) {
    this.stopRun(section)
    const generation = this.runGenerations.get(section) ?? 0
    const controller = new AbortController()
    this.runs.set(section, controller)
    this.set({ working: new Set(this.state.working).add(section) })
    this.setIn('results', section, workingText)
    this.setIn('failures', section, undefined)
    block(controller.signal)
      .then(
        (output) => {
          if (!controller.signal.aborted) this.setIn('results', section, output)
        },
        (error) => {
          if (!controller.signal.aborted && !isAbort(error))
            this.fail(section, describe(error))
        },
      )
      .finally(() => {
        if (
          this.runGenerations.get(section) === generation &&
          this.state.working.has(section)
        ) {
          const working = new Set(this.state.working)
          working.delete(section)
          this.set({ working })
        }
      })
  }

  /** Stops following `section`'s previous operation, without cancelling the operation. */
  private stopWatching(section: Section) {
    this.watchers.get(section)?.abort()
    this.watchers.delete(section)
    this.setIn('watchFailures', section, undefined)
  }

  /**
   * Follows an operation's state changes into `onState` until the subscription ends: `next()`
   * resolves `undefined` once the state is final. The first update is the current state.
   */
  private watch<S>(
    section: Section,
    updates: Updates<S>,
    onState: (state: S) => void,
  ) {
    this.watchers.get(section)?.abort()
    this.setIn('watchFailures', section, undefined)
    const controller = new AbortController()
    this.watchers.set(section, controller)
    ;(async () => {
      try {
        for (;;) {
          const state = await updates.next({ signal: controller.signal })
          if (controller.signal.aborted || state === undefined) return
          onState(state)
        }
      } catch (error) {
        if (!controller.signal.aborted && !isAbort(error)) {
          this.setIn('watchFailures', section, reason(error))
        }
      } finally {
        free(updates)
      }
    })()
  }

  /**
   * Waits for the next deposit to `address`, then follows its operation. The wallet yields
   * deposits to any address it has handed out, so the ones to other addresses are skipped.
   */
  private watchNextDeposit(deposits: OnchainDepositsLike, address: string) {
    const controller = new AbortController()
    this.watchers.set('deposit', controller)
    const { signal } = controller
    ;(async () => {
      try {
        let found = await deposits.next({ signal })
        while (
          !signal.aborted &&
          (await found.details({ signal })).address !== address
        ) {
          found = await deposits.next({ signal })
        }
        if (signal.aborted) return
        this.set({ depositFound: true })
        // `watch` replaces this watcher with the deposit's own: the hand-over.
        this.watch('deposit', found.updates(), (state) =>
          this.set({ depositState: state }),
        )
      } catch (error) {
        // The address stays on screen above the error: it may already have been shown to a
        // payer.
        if (!signal.aborted && !isAbort(error))
          this.setIn('watchFailures', 'deposit', reason(error))
      } finally {
        // The deposit found, if any, is followed through its own cursor, which `watch` frees.
        free(deposits)
      }
    })()
  }
}

/** Whole, non-negative amounts only, as BigInt so a full u64 stays exact. */
export function parseAmount(text: string): bigint | undefined {
  const trimmed = text.trim()
  if (!/^\d+$/.test(trimmed)) return undefined
  const value = BigInt(trimmed)
  // The SDK takes a u64: anything larger is no amount at all.
  return value <= maxU64 ? value : undefined
}

const maxU64 = 2n ** 64n - 1n

/**
 * A whole, positive number of sats in msats, or `undefined` when there is none or it does not
 * fit a u64 once multiplied.
 */
export function satsToMsats(text: string): bigint | undefined {
  const sats = parseAmount(text)
  if (sats === undefined || sats === 0n) return undefined
  const msats = sats * 1000n
  return msats <= maxU64 ? msats : undefined
}

/** "1012 sat", or "1012 sat (1012250 msat)" when there is a remainder. */
function formatMsats(msats: bigint): string {
  const sats = msats / 1000n
  return msats % 1000n === 0n ? `${sats} sat` : `${sats} sat (${msats} msat)`
}

/**
 * A federation's status, or none when it cannot be read: the status is shown as unknown, and the
 * attach or recovery it is read for carries on.
 */
function statusOf(sdk: SdkLike, id: string): FederationStatus | undefined {
  try {
    return sdk.federationStatus(id)
  } catch {
    return undefined
  }
}

function sameList(a: FederationInfo[], b: FederationInfo[]): boolean {
  if (a.length !== b.length) return false
  return a.every((info, i) => {
    const other = b[i]
    return (
      other !== undefined &&
      info.id === other.id &&
      info.name === other.name &&
      JSON.stringify(info.status, bigintSafe) ===
        JSON.stringify(other.status, bigintSafe)
    )
  })
}

function bigintSafe(_key: string, value: unknown) {
  return typeof value === 'bigint' ? value.toString() : value
}

/** The one model for the app, shared by every screen. */
export const model = new DemoModel()

/** The model's current state, re-rendering the caller on every change. */
export function useDemo(): DemoState {
  return useSyncExternalStore(model.subscribe, model.getState)
}

/**
 * Calls `close` once another federation is attached, for a screen about the one attached when it
 * opened. Any attach counts, even one that reattaches the same federation: it replaces the
 * handles the screen read through, and clears the quotes and failures it shows.
 */
export function useCloseOnAttach(close: () => void) {
  const { attachments } = useDemo()
  const opened = useRef(attachments)
  useEffect(() => {
    if (attachments !== opened.current) close()
  }, [attachments, close])
}
