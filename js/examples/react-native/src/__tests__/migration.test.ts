import { readFileSync } from 'node:fs'
import { URL } from 'node:url'
import ts from 'typescript'
import { describe, expect, it, vi } from 'vitest'

const guide = readFileSync(
  new URL('../../../../../docs/react-native/migration.md', import.meta.url),
  'utf8',
)
function compile(name: string) {
  const snippet = guide
    .split('```ts [' + name + ']\n')[1]!
    .split('\n```')[0]!
    .replace(/^import .*$/gm, '')
    .replace(/^export /gm, '')
  return ts.transpileModule(snippet, {
    compilerOptions: {
      target: ts.ScriptTarget.ES2022,
      module: ts.ModuleKind.None,
    },
  }).outputText
}
const run = new (Object.getPrototypeOf(async () => undefined).constructor)(
  'session',
  'choice',
  'store',
  `${compile('setup.ts')}\nreturn 'saved'`,
) as (session: unknown, choice: unknown, store: unknown) => Promise<string>
const { resumeSetup, cancelRestore } = new Function(
  'RecoveryState_Tags',
  `${compile('resume-setup.ts')}; return {resumeSetup, cancelRestore}`,
)({ Done: 'Done' })

function fixture() {
  let seeded = false
  let stage: unknown
  const stored = new Set<string>()
  const opened = new Set<string>()
  const recovery = new Map<string, unknown>()
  const session = {
    sdk: {
      hasMnemonic: () => seeded,
      setMnemonic: vi.fn(async () => {
        seeded = true
      }),
      exportMnemonic: () => ({ words: () => ['private', 'backup'] }),
      recoveryStatus: vi.fn(async (id: string) => {
        if (!opened.has(id)) throw new Error('FederationClosed')
        return recovery.get(id)
      }),
      storedFederations: () => [...stored].map((id) => ({ id })),
      reopenFederation: vi.fn(async (id: string) => {
        if (!stored.has(id)) throw new Error('InvalidInput')
        opened.add(id)
        return { id: () => id }
      }),
      resumeRecovery: vi.fn(),
      recover: vi.fn(async (invite: { federationId(): string }) => {
        const id = invite.federationId()
        stored.add(id)
        opened.add(id)
        recovery.set(id, { tag: 'Done' })
        return { progress: { awaitFinal: async () => ({ tag: 'Done' }) } }
      }),
    },
    Mnemonic: { generate: vi.fn(() => ({})), fromWords: vi.fn(() => ({})) },
    InviteCode: {
      parse: vi.fn((code: string) => {
        if (code === 'bad-invite') throw new Error('InvalidInput')
        return { federationId: () => code }
      }),
    },
  }
  const store = {
    read: async () => stage,
    write: vi.fn(async (value: unknown) => {
      stage = value
    }),
  }
  return { session, store, stored, opened, recovery }
}
const restore = (invites = ['B']) => ({
  kind: 'restore',
  words: ['private'],
  invites,
})
async function ready(f: ReturnType<typeof fixture>) {
  await f.session.sdk.setMnemonic()
  await f.store.write({ kind: 'ready' })
  f.store.write.mockClear()
  f.session.sdk.setMnemonic.mockClear()
}

describe('migration guide with a shared session', () => {
  it('validates explicit Restore words and preserves ready on mismatch', async () => {
    const f = fixture()
    await ready(f)
    f.session.sdk.setMnemonic.mockRejectedValueOnce(new Error('SeedMismatch'))
    await expect(run(f.session, restore(), f.store)).rejects.toThrow(
      'SeedMismatch',
    )
    expect(f.session.sdk.setMnemonic).toHaveBeenCalledTimes(1)
    expect(f.store.write).not.toHaveBeenCalled()
    expect(await f.store.read()).toEqual({ kind: 'ready' })
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
  })

  it('guards Create on an existing wallet without generating words or replacing ready', async () => {
    const f = fixture()
    await ready(f)
    expect(await run(f.session, { kind: 'create' }, f.store)).toBe('saved')
    expect(f.session.Mnemonic.generate).not.toHaveBeenCalled()
    expect(f.store.write).not.toHaveBeenCalled()
    expect(await f.store.read()).toEqual({ kind: 'ready' })
  })

  it('rejects malformed invites before replacing ready, so the next launch stays usable', async () => {
    const f = fixture()
    await ready(f)
    await expect(
      run(f.session, restore(['B', 'bad-invite']), f.store),
    ).rejects.toThrow('InvalidInput')
    expect(f.store.write).not.toHaveBeenCalled()
    expect(f.session.sdk.recover).not.toHaveBeenCalled()
    expect(f.session.sdk.reopenFederation).not.toHaveBeenCalled()
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
  })

  it('preflights the whole batch and preserves ready when A was joined without recovery', async () => {
    const f = fixture()
    await ready(f)
    f.stored.add('A')
    await expect(run(f.session, restore(['B', 'A']), f.store)).rejects.toThrow(
      'joined without recovery',
    )
    expect(f.session.sdk.reopenFederation).toHaveBeenCalledWith('A')
    expect(
      f.session.sdk.reopenFederation.mock.invocationCallOrder[0],
    ).toBeLessThan(f.session.sdk.recoveryStatus.mock.invocationCallOrder[0]!)
    expect(f.session.sdk.recover).not.toHaveBeenCalled()
    expect(f.store.write).not.toHaveBeenCalled()
    expect(await f.store.read()).toEqual({ kind: 'ready' })
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
  })

  it('can cancel an additional Restore after a network/config rejection and return to the working wallet', async () => {
    const f = fixture()
    await ready(f)
    f.stored.add('A')
    await run(f.session, restore(), f.store)
    expect(await f.store.read()).toEqual({
      kind: 'restore',
      invites: ['B'],
      returnToReady: true,
    })
    f.session.sdk.recover.mockRejectedValueOnce(
      new Error('UnsupportedFederation'),
    )
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'UnsupportedFederation',
    )
    await cancelRestore(f.store)
    expect(await f.store.read()).toEqual({ kind: 'ready' })
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
    expect(f.stored.has('A')).toBe(true)
    expect(f.session.sdk.hasMnemonic()).toBe(true)
    expect(f.session.sdk.recover).toHaveBeenCalledTimes(1)
  })

  it('keeps the cancel route when retrying an additional Restore', async () => {
    const f = fixture()
    await ready(f)
    await run(f.session, restore(), f.store)
    await run(f.session, restore(['C']), f.store)
    await cancelRestore(f.store)
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
  })

  it('does not let a stale ready marker cancel initial seed import into an unfinished wallet', async () => {
    const f = fixture()
    await f.store.write({ kind: 'ready' })
    await run(f.session, restore(), f.store)
    expect(await f.store.read()).toEqual({ kind: 'restore', invites: ['B'] })
    await expect(cancelRestore(f.store)).rejects.toThrow(
      'Initial setup must finish',
    )
  })

  it('persists backup before the seed and resumes until confirmation', async () => {
    const f = fixture()
    f.session.sdk.setMnemonic.mockImplementationOnce(async () => {
      expect(await f.store.read()).toEqual({ kind: 'backup' })
      f.session.sdk.hasMnemonic = () => true
    })
    await run(f.session, { kind: 'create' }, f.store)
    await expect(
      resumeSetup(f.session, f.store, async () => {
        throw new Error('app closed')
      }),
    ).rejects.toThrow('app closed')
    expect(await f.store.read()).toEqual({ kind: 'backup' })
    const confirm = vi.fn(async () => undefined)
    expect(await resumeSetup(f.session, f.store, confirm)).toBe('wallet')
    expect(confirm).toHaveBeenCalledWith(['private', 'backup'])
  })

  it('recovers the first unattached federation without querying its unavailable status', async () => {
    const f = fixture()
    await expect(f.session.sdk.recoveryStatus('B')).rejects.toThrow(
      'FederationClosed',
    )
    f.session.sdk.recoveryStatus.mockClear()
    await run(f.session, restore(), f.store)
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
    expect(f.session.sdk.recover).toHaveBeenCalledTimes(1)
    expect(f.session.sdk.recoveryStatus).not.toHaveBeenCalled()
  })

  it('retains initial Restore after interruption and opens its stored federation before resuming', async () => {
    const f = fixture()
    await run(f.session, restore(), f.store)
    f.session.sdk.recover.mockRejectedValueOnce(new Error('interrupted'))
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'interrupted',
    )
    await expect(cancelRestore(f.store)).rejects.toThrow(
      'Initial setup must finish',
    )
    f.stored.add('B')
    f.recovery.set('B', { tag: 'Recovering' })
    f.session.sdk.resumeRecovery.mockResolvedValue({
      progress: { awaitFinal: async () => ({ tag: 'Failed' }) },
    })
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'Recovery did not complete',
    )
    expect(await f.store.read()).toEqual({ kind: 'restore', invites: ['B'] })
    f.session.sdk.resumeRecovery.mockResolvedValue({
      progress: { awaitFinal: async () => ({ tag: 'Done' }) },
    })
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
    expect(f.session.sdk.reopenFederation).toHaveBeenCalledWith('B')
    expect(f.session.sdk.resumeRecovery).toHaveBeenCalledWith('B')
  })

  it('does not route a stored seed without onboarding metadata straight to the wallet', async () => {
    const f = fixture()
    await f.session.sdk.setMnemonic()
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe(
      'check-existing-wallet',
    )
  })
})
