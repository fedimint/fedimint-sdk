import {
  openSdk,
  SdkError,
  type BalanceUpdatesLike,
  type Proxied,
  type SdkSession,
} from '@fedimint/web-sdk'
import './style.css'

const form = document.querySelector<HTMLFormElement>('#join-form')!
const inviteInput = document.querySelector<HTMLTextAreaElement>('#invite-code')!
const joinButton = document.querySelector<HTMLButtonElement>('#join-button')!
const closeButton = document.querySelector<HTMLButtonElement>('#close-button')!
const status = document.querySelector<HTMLParagraphElement>('#status')!
const federationName =
  document.querySelector<HTMLHeadingElement>('#federation-name')!
const balance = document.querySelector<HTMLParagraphElement>('#balance')!

let session: SdkSession | undefined
let balanceAbort: AbortController | undefined

function showError(error: unknown): void {
  const message =
    error instanceof SdkError
      ? `${error.code}: ${error.reason}`
      : error instanceof Error
        ? `${error.name}: ${error.message}`
        : String(error)
  status.textContent = `Error: ${message}`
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
      balance.textContent = `${amount.toLocaleString()} msat`
    }
  } catch (error) {
    if (!controller.signal.aborted) showError(error)
  }
}

form.addEventListener('submit', async (event) => {
  event.preventDefault()
  joinButton.disabled = true
  status.textContent = 'Opening SDK…'

  try {
    const currentSession =
      session ?? (await openSdk({ storage: 'fedimint-browser-example' }))
    session = currentSession
    const invite = await currentSession.InviteCode.parse(
      inviteInput.value.trim(),
    )
    const id = await invite.federationId()
    const federation =
      (await currentSession.sdk.federation(id)) ??
      (await currentSession.sdk.join(invite))

    stopBalanceUpdates()
    const name = await federation.name()
    const currentBalance = await federation.balance()
    const updates = await federation.balanceUpdates()
    federationName.textContent = name ?? 'Federation'
    balance.textContent = `${currentBalance.toLocaleString()} msat`
    status.textContent = 'Connected · balance updates are live'
    closeButton.hidden = false
    void watchBalance(currentSession, updates)
  } catch (error) {
    showError(error)
    closeButton.hidden = session === undefined
  } finally {
    joinButton.disabled = false
  }
})

closeButton.addEventListener('click', async () => {
  joinButton.disabled = true
  closeButton.disabled = true
  stopBalanceUpdates()
  try {
    await session?.close()
    session = undefined
    federationName.textContent = ''
    balance.textContent = ''
    status.textContent = 'Wallet closed'
    closeButton.hidden = true
  } catch (error) {
    showError(error)
  } finally {
    joinButton.disabled = false
    closeButton.disabled = false
  }
})

window.addEventListener('pagehide', () => {
  balanceAbort?.abort()
  void session?.close()
})
