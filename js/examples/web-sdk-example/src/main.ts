import {
  Network,
  openSdk,
  SdkError,
  type BalanceUpdatesLike,
  type FederationPreview,
  type InviteCodeLike,
  type Proxied,
  type SdkSession,
} from '@fedimint/web-sdk'
import './style.css'

const form = document.querySelector<HTMLFormElement>('#join-form')!
const inviteInput = document.querySelector<HTMLTextAreaElement>('#invite-code')!
const previewButton =
  document.querySelector<HTMLButtonElement>('#preview-button')!
const joinButton = document.querySelector<HTMLButtonElement>('#join-button')!
const closeButton = document.querySelector<HTMLButtonElement>('#close-button')!
const notice = document.querySelector<HTMLParagraphElement>('#notice')!
const previewCard = document.querySelector<HTMLElement>('#preview-card')!
const previewName = document.querySelector<HTMLSpanElement>('#preview-name')!
const previewNetwork =
  document.querySelector<HTMLSpanElement>('#preview-network')!
const previewGuardians =
  document.querySelector<HTMLSpanElement>('#preview-guardians')!
const previewModules =
  document.querySelector<HTMLSpanElement>('#preview-modules')!
const federationName =
  document.querySelector<HTMLHeadingElement>('#federation-name')!
const balance = document.querySelector<HTMLParagraphElement>('#balance')!
const federationState =
  document.querySelector<HTMLSpanElement>('#federation-state')!

let session: SdkSession | undefined
let invite: Proxied<InviteCodeLike> | undefined
let preview: FederationPreview | undefined
let balanceAbort: AbortController | undefined

function setNotice(message: string, kind: 'info' | 'success' | 'error'): void {
  notice.textContent = message
  notice.dataset.kind = kind
  notice.hidden = false
}

function showError(error: unknown): void {
  const message =
    error instanceof SdkError
      ? `${error.code}: ${error.reason}`
      : error instanceof Error
        ? `${error.name}: ${error.message}`
        : String(error)
  setNotice(message, 'error')
}

function formatSats(msats: bigint): string {
  const sats = msats / 1000n
  const millisats = msats % 1000n
  const fraction = millisats.toString().padStart(3, '0').replace(/0+$/, '')
  return fraction
    ? `${sats.toLocaleString()}.${fraction}`
    : sats.toLocaleString()
}

function stopBalanceUpdates(): void {
  balanceAbort?.abort()
  balanceAbort = undefined
}

async function watchBalance(
  currentSession: SdkSession,
  updates: Proxied<BalanceUpdatesLike>,
): Promise<void> {
  const controller = new AbortController()
  balanceAbort = controller
  try {
    while (!controller.signal.aborted) {
      const amount = await updates.next({ signal: controller.signal })
      if (session !== currentSession || controller.signal.aborted) return
      balance.textContent = formatSats(amount)
    }
  } catch (error) {
    if (!controller.signal.aborted) showError(error)
  }
}

async function getSession(): Promise<SdkSession> {
  session ??= await openSdk({ storage: 'fedimint-browser-example' })
  closeButton.hidden = false
  return session
}

function renderPreview(details: FederationPreview): void {
  previewName.textContent = details.name ?? 'Unnamed federation'
  previewNetwork.textContent = Network[details.network]
  previewGuardians.textContent = details.guardians.toString()
  previewModules.textContent = details.modules.join(', ')
  previewCard.hidden = false
}

inviteInput.addEventListener('input', () => {
  invite = undefined
  preview = undefined
  previewCard.hidden = true
  joinButton.disabled = true
  notice.hidden = true
})

previewButton.addEventListener('click', async () => {
  previewButton.disabled = true
  joinButton.disabled = true
  setNotice('Checking federation invite…', 'info')

  try {
    const currentSession = await getSession()
    invite = await currentSession.InviteCode.parse(inviteInput.value.trim())
    preview = await currentSession.sdk.preview(invite)
    renderPreview(preview)
    joinButton.disabled = false
    setNotice('Federation invite is ready to join.', 'success')
  } catch (error) {
    invite = undefined
    preview = undefined
    previewCard.hidden = true
    showError(error)
  } finally {
    previewButton.disabled = false
  }
})

form.addEventListener('submit', async (event) => {
  event.preventDefault()
  const currentSession = session
  const currentInvite = invite
  const currentPreview = preview
  if (!currentSession || !currentInvite || !currentPreview) {
    setNotice('Preview the invite before joining.', 'error')
    return
  }

  joinButton.disabled = true
  setNotice('Joining federation…', 'info')

  try {
    const federation =
      (await currentSession.sdk.federation(currentPreview.id)) ??
      (await currentSession.sdk.join(currentInvite))

    stopBalanceUpdates()
    const [name, amount, updates] = await Promise.all([
      federation.name(),
      federation.balance(),
      federation.balanceUpdates(),
    ])
    federationName.textContent = name ?? 'Unnamed federation'
    balance.textContent = formatSats(amount)
    federationState.textContent = 'Connected'
    federationState.dataset.connected = 'true'
    setNotice('Balance updates are live.', 'success')
    void watchBalance(currentSession, updates)
  } catch (error) {
    showError(error)
  } finally {
    joinButton.disabled = false
  }
})

closeButton.addEventListener('click', async () => {
  closeButton.disabled = true
  previewButton.disabled = true
  joinButton.disabled = true
  stopBalanceUpdates()
  try {
    await session?.close()
    session = undefined
    invite = undefined
    preview = undefined
    previewCard.hidden = true
    federationName.textContent = 'No federation joined'
    balance.textContent = '—'
    federationState.textContent = 'Not connected'
    federationState.dataset.connected = 'false'
    closeButton.hidden = true
    setNotice('Wallet session closed.', 'info')
  } catch (error) {
    showError(error)
  } finally {
    closeButton.disabled = false
    previewButton.disabled = false
    joinButton.disabled = !preview
  }
})

window.addEventListener('pagehide', () => {
  balanceAbort?.abort()
  void session?.close()
})
