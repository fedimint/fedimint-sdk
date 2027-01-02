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
const { resumeSetup, cancelRestore, skipFederation } = new Function(
  'RecoveryState_Tags',
  `${compile('resume-setup.ts')}; return {resumeSetup, cancelRestore, skipFederation}`,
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
      returnTo: 'ready',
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

  it('keeps B pending when a retry supplies only the already recovered A', async () => {
    const f = fixture()
    await run(f.session, restore(['A', 'B']), f.store)
    const recover = f.session.sdk.recover.getMockImplementation()!
    f.session.sdk.recover
      .mockImplementationOnce(recover)
      .mockRejectedValueOnce(new Error('interrupted'))
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'interrupted',
    )
    expect([...f.stored]).toEqual(['A'])
    f.opened.clear()
    await run(f.session, restore(['A']), f.store)
    expect(await f.store.read()).toEqual({
      kind: 'restore',
      invites: ['A', 'B'],
    })
    f.session.sdk.recover.mockRejectedValueOnce(new Error('offline'))
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'offline',
    )
    expect(await f.store.read()).toEqual({
      kind: 'restore',
      invites: ['A', 'B'],
    })
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
    expect([...f.stored]).toEqual(['A', 'B'])
    expect(await f.store.read()).toEqual({ kind: 'ready' })
    expect(f.session.sdk.resumeRecovery).not.toHaveBeenCalled()
  })

  it('preserves usable legacy memberships without certifying setup or unlocking pending ones', async () => {
    const f = fixture()
    await f.session.sdk.setMnemonic()
    for (const id of ['closed', 'joined', 'done', 'running', 'failed'])
      f.stored.add(id)
    f.session.sdk.reopenFederation.mockRejectedValueOnce(
      new Error('unreachable'),
    )
    f.recovery.set('done', { tag: 'Done' })
    f.recovery.set('running', { tag: 'Running' })
    f.recovery.set('failed', { tag: 'Failed' })
    const confirm = vi.fn()
    expect(await resumeSetup(f.session, f.store, confirm)).toEqual({
      kind: 'existing-wallet',
      usable: ['joined', 'done'],
      pending: ['running', 'failed'],
      unavailable: ['closed'],
    })
    expect(confirm).not.toHaveBeenCalled()
    expect(f.store.write).not.toHaveBeenCalled()
    expect(f.session.sdk.resumeRecovery).not.toHaveBeenCalled()
  })

  it('tries B despite A repeatedly failing and makes progress after explicitly skipping A', async () => {
    const f = fixture()
    await run(f.session, restore(['A', 'B']), f.store)
    const recover = f.session.sdk.recover.getMockImplementation()!
    f.session.sdk.recover.mockImplementation(async (invite) => {
      if (invite.federationId() === 'A') throw new Error('A offline')
      return recover(invite)
    })
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'A offline',
    )
    expect([...f.stored]).toEqual(['B'])
    expect(await f.store.read()).toEqual({
      kind: 'restore',
      invites: ['A', 'B'],
    })
    f.opened.clear()
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'A offline',
    )
    expect(f.session.sdk.resumeRecovery).not.toHaveBeenCalled()
    await skipFederation(f.session, f.store, 'A')
    expect(await f.store.read()).toEqual({ kind: 'restore', invites: ['B'] })
    await expect(skipFederation(f.session, f.store, 'B')).rejects.toThrow(
      'Add another federation first',
    )
    expect(await f.store.read()).toEqual({ kind: 'restore', invites: ['B'] })
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
    expect(await f.store.read()).toEqual({ kind: 'ready' })
    expect([...f.stored]).toEqual(['B'])
  })

  it('keeps an attached failed federation and the return route when skipping it', async () => {
    const f = fixture()
    await ready(f)
    await run(f.session, restore(['A', 'B']), f.store)
    f.stored.add('A')
    f.recovery.set('A', { tag: 'Failed' })
    f.session.sdk.resumeRecovery.mockResolvedValueOnce({
      progress: { awaitFinal: async () => ({ tag: 'Failed' }) },
    })
    await expect(resumeSetup(f.session, f.store, vi.fn())).rejects.toThrow(
      'Recovery did not complete',
    )
    expect([...f.stored]).toEqual(['A', 'B'])
    await skipFederation(f.session, f.store, 'A')
    expect(await f.store.read()).toEqual({
      kind: 'restore',
      invites: ['B'],
      returnTo: 'ready',
    })
    expect(f.recovery.get('A')).toEqual({ tag: 'Failed' })
    expect([...f.stored]).toEqual(['A', 'B'])
    await cancelRestore(f.store)
    expect(await resumeSetup(f.session, f.store, vi.fn())).toBe('wallet')
  })

  it('does not mark setup ready even when a failed attempt rejects without a value', async () => {
    const f = fixture()
    await run(f.session, restore(['A', 'B']), f.store)
    f.session.sdk.recover.mockRejectedValueOnce(undefined)
    await expect(
      resumeSetup(f.session, f.store, vi.fn()),
    ).rejects.toBeUndefined()
    expect([...f.stored]).toEqual(['B'])
    expect(await f.store.read()).toEqual({
      kind: 'restore',
      invites: ['A', 'B'],
    })
  })

  it('can cancel a failed additional Restore on a legacy wallet after a retry', async () => {
    const f = fixture()
    await f.session.sdk.setMnemonic()
    f.stored.add('A')
    const confirm = vi.fn()
    const original = {
      kind: 'existing-wallet',
      usable: ['A'],
      pending: [],
      unavailable: [],
    }
    expect(await resumeSetup(f.session, f.store, confirm)).toEqual(original)
    await run(f.session, restore(['B']), f.store)
    f.session.sdk.recover.mockRejectedValue(new Error('offline'))
    await expect(resumeSetup(f.session, f.store, confirm)).rejects.toThrow(
      'offline',
    )
    await run(f.session, restore(['B']), f.store)
    await cancelRestore(f.store)
    expect(await f.store.read()).toBeUndefined()
    f.opened.clear()
    expect(await resumeSetup(f.session, f.store, confirm)).toEqual(original)
    expect(confirm).not.toHaveBeenCalled()
    expect([...f.stored]).toEqual(['A'])
  })

  it('does not route a stored seed without onboarding metadata straight to the wallet', async () => {
    const f = fixture()
    await f.session.sdk.setMnemonic()
    const confirm = vi.fn()
    expect(await resumeSetup(f.session, f.store, confirm)).toBe(
      'check-existing-wallet',
    )
    expect(confirm).not.toHaveBeenCalled()
    expect(f.store.write).not.toHaveBeenCalled()
  })
})
