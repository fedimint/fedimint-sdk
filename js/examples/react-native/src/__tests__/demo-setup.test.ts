import { beforeEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({
  files: new Map<string, string>(),
  openSdk: vi.fn(),
  generate: vi.fn(() => ({ words: ['new', 'words'] })),
  unlink: vi.fn(),
  move: vi.fn(),
}))
vi.mock('react-native', () => ({
  Platform: { OS: 'android' },
  Alert: { alert: vi.fn() },
}))
vi.mock('react-native-fs', () => ({
  default: {
    DocumentDirectoryPath: '/documents',
    exists: async (path: string) => mocks.files.has(path),
    mkdir: async () => {},
    readDir: async () => [],
    readFile: async (path: string) => {
      if (!mocks.files.has(path)) throw new Error('not found')
      return mocks.files.get(path)
    },
    writeFile: async (path: string, value: string) => {
      mocks.files.set(path, value)
    },
    unlink: mocks.unlink,
    moveFile: mocks.move,
  },
}))
vi.mock('@fedimint/react-native', () => ({
  openSdk: mocks.openSdk,
  Mnemonic: {
    generate: mocks.generate,
    fromWords: (words: string[]) => ({ words }),
  },
  OperationKind: Object.fromEntries(
    [
      'EcashSend',
      'EcashReceive',
      'LnSend',
      'LnReceive',
      'OnchainSend',
      'OnchainReceive',
      'Recovery',
      'Unknown',
    ].map((x) => [x, x]),
  ),
  ErrorCode: {
    StorageInUse: 'StorageInUse',
    FederationClosed: 'FederationClosed',
  },
  FederationStatus_Tags: { Recovering: 'Recovering' },
}))
vi.mock('../model/auth', () => ({ authenticateOwner: async () => 'ok' }))
vi.mock('../model/errors', () => ({
  reason: (e: Error) => e.message,
  describe: (e: Error) => e.message,
  isAbort: (e: Error) => e.name === 'AbortError',
  sdkError: () => undefined,
}))

function session(initial?: string[]) {
  let words = initial
  return {
    sdk: {
      hasMnemonic: () => words !== undefined,
      setMnemonic: vi.fn(async (value: { words: string[] }) => {
        if (words && words.join(' ') !== value.words.join(' '))
          throw new Error('SeedMismatch')
        words = value.words
      }),
      exportMnemonic: () => ({ words: () => words }),
      storedFederations: () => [],
      federations: () => [],
      federationStatusUpdates: () => ({ next: () => new Promise(() => {}) }),
    },
    close: vi.fn(async () => {}),
  }
}
const pendingBackup = '/documents/fedimint-backup-pending'

async function load() {
  const { DemoModel } = await import('../model/DemoModel')
  return new DemoModel()
}
async function settled(model: Awaited<ReturnType<typeof load>>) {
  await vi.waitFor(() => {
    expect(model.isAttaching).toBe(false)
    expect(model.getState().working.has('wallet')).toBe(false)
  })
}

beforeEach(() => {
  vi.resetModules()
  mocks.files.clear()
  mocks.openSdk.mockReset()
  mocks.generate.mockClear()
  mocks.unlink.mockReset().mockImplementation(async (path: string) => {
    mocks.files.delete(path)
  })
  mocks.move
    .mockReset()
    .mockImplementation(async (from: string, to: string) => {
      const value = mocks.files.get(from)
      if (value === undefined) throw new Error('not found')
      mocks.files.set(to, value)
      mocks.files.delete(from)
    })
})

describe('unified demo explicit setup', () => {
  it('keeps passive startup seedless and reuses that session for Restore', async () => {
    let resolve!: (opened: ReturnType<typeof session>) => void
    const pending = new Promise<ReturnType<typeof session>>((done) => {
      resolve = done
    })
    const opened = session()
    mocks.openSdk.mockReturnValueOnce(pending)
    const model = await load()
    model.openWallet(true)
    // A setup tap during startup cannot start another opener or publish a closed handle.
    model.setRestoreWords('restored words')
    model.openWallet()
    expect(mocks.openSdk).toHaveBeenCalledTimes(0) // prepareDataDir is still pending
    resolve(opened)
    await settled(model)
    expect(model.getState().hasSdk).toBe(false)
    expect(opened.sdk.setMnemonic).not.toHaveBeenCalled()
    expect(mocks.generate).not.toHaveBeenCalled()
    model.openWallet()
    await settled(model)
    expect(model.getState().hasSdk).toBe(true)
    expect(opened.sdk.exportMnemonic().words()).toEqual(['restored', 'words'])
    expect(mocks.openSdk).toHaveBeenCalledTimes(1)
    expect(opened.close).not.toHaveBeenCalled()
    expect(mocks.unlink).not.toHaveBeenCalledWith('/documents/fedimint')
    expect(mocks.move).not.toHaveBeenCalled()
  })

  it('records backup before the seed, resumes it after restart, and persists confirmation', async () => {
    const created = session()
    const commit = created.sdk.setMnemonic.getMockImplementation()!
    created.sdk.setMnemonic.mockImplementation(async (value) => {
      expect(mocks.files.has(pendingBackup)).toBe(true)
      await commit(value)
    })
    mocks.openSdk.mockResolvedValueOnce(created)
    const model = await load()
    model.openWallet()
    await settled(model)
    expect(model.getState()).toMatchObject({
      walletOrigin: 'created',
      backedUp: false,
    })
    expect(mocks.generate).toHaveBeenCalledTimes(1)

    // New model and SDK handle, retaining only files and the SDK's durable seed.
    const reopened = session(['new', 'words'])
    mocks.openSdk.mockResolvedValueOnce(reopened)
    const restarted = await load()
    restarted.openWallet(true)
    await settled(restarted)
    expect(restarted.getState()).toMatchObject({
      walletOrigin: 'created',
      backedUp: false,
    })
    expect(reopened.sdk.setMnemonic).not.toHaveBeenCalled()
    restarted.markBackedUp()
    await settled(restarted)
    expect(restarted.getState().backedUp).toBe(true)
    expect(mocks.files.has(pendingBackup)).toBe(false)
  })

  it('keeps existing words and setup metadata intact on a mismatch', async () => {
    const opened = session(['original', 'words'])
    mocks.files.set(pendingBackup, '')
    mocks.openSdk.mockResolvedValueOnce(opened)
    const model = await load()
    model.openWallet(true)
    await settled(model)
    model.setRestoreWords('different words')
    model.openWallet()
    await settled(model)
    expect(model.getState().failures.wallet).toBe('SeedMismatch')
    expect(opened.sdk.exportMnemonic().words()).toEqual(['original', 'words'])
    expect(mocks.files.has(pendingBackup)).toBe(true)
    expect(opened.close).not.toHaveBeenCalled()
    expect(mocks.move).not.toHaveBeenCalled()
    expect(mocks.openSdk).toHaveBeenCalledTimes(1)
  })

  it('retries failed Create on the same session and permits explicit Restore instead', async () => {
    const opened = session()
    opened.sdk.setMnemonic.mockRejectedValueOnce(new Error('Storage'))
    mocks.openSdk.mockResolvedValueOnce(opened)
    const model = await load()
    model.openWallet()
    await settled(model)
    expect(model.getState().hasSdk).toBe(false)
    model.setRestoreWords('restored words')
    model.openWallet()
    await settled(model)
    expect(model.getState()).toMatchObject({
      hasSdk: true,
      walletOrigin: 'restored',
      recoversOnJoin: true,
    })
    expect(mocks.files.has(pendingBackup)).toBe(false)
    expect(mocks.openSdk).toHaveBeenCalledTimes(1)
    expect(opened.close).not.toHaveBeenCalled()
  })

  it('does not complete backup when its persistent marker cannot be cleared', async () => {
    const opened = session(['new', 'words'])
    mocks.files.set(pendingBackup, '')
    mocks.openSdk.mockResolvedValueOnce(opened)
    const model = await load()
    model.openWallet(true)
    await settled(model)
    mocks.unlink.mockRejectedValueOnce(new Error('cannot save confirmation'))
    model.markBackedUp()
    await settled(model)
    expect(model.getState().backedUp).toBe(false)
    expect(mocks.files.has(pendingBackup)).toBe(true)
  })

  it('sets words without replacement if a previously stuck location opens seedless', async () => {
    const opened = session()
    mocks.openSdk.mockResolvedValueOnce(opened)
    const model = await load()
    expect(await model.restoreStuckWallet(['restored', 'words'])).toBe(true)
    expect(opened.sdk.exportMnemonic().words()).toEqual(['restored', 'words'])
    expect(mocks.move).not.toHaveBeenCalled()
    expect(mocks.unlink).not.toHaveBeenCalledWith('/documents/fedimint')
  })

  it('moves unfinished backup metadata with the old wallet and restores it on replacement failure', async () => {
    const storage = await import('../model/storage')
    mocks.files.set('/documents/fedimint', 'wallet')
    await storage.rememberBackup()
    await storage.beginReplace()
    expect(await storage.backupPending()).toBe(false)
    await storage.undoReplace()
    expect(await storage.backupPending()).toBe(true)
    expect(mocks.files.get('/documents/fedimint')).toBe('wallet')
  })
})
