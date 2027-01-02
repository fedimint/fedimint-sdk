/* eslint-disable no-console */
import { APP_TITLE, AppiumTestBase } from '../configs/appium/AppiumTestBase'
import { FaucetClient } from '../faucet/FaucetClient'

// Second test that joins no federation: `InviteCode.parse` + `federationId()`,
// which the example app exposes in its own section. Parsing an invite code
// talks to no guardian, so the app stays offline like in MnemonicService — but
// it covers a different shape of the binding surface: a value type constructed
// from a string, rather than the SDK handle itself.
//
// It also exercises the harness's multi-test path: the runner resets the app
// between tests whose declared state differs (see MnemonicService.produces).
export class InviteCodeService extends AppiumTestBase {
  async execute(): Promise<void> {
    console.log('Starting InviteCodeService test')

    await this.waitForText(APP_TITLE, 0, true, 30000)

    // The harness pre-fills no invite code, and none is hardcoded here: the
    // code is the one devimint's faucet hands out for the federation of this
    // run, the same one the join fixture types in.
    const inviteCode = (await new FaucetClient().getInviteCode()).trim()
    if (!inviteCode.startsWith('fed1')) {
      throw new Error(
        `Expected a fed1… invite code from the faucet, got: "${inviteCode}"`,
      )
    }

    // The parse section sits below the fold on a phone-sized screen, and the
    // keyboard covers what is left of it once the field has focus.
    await this.scrollToElement('parseInvite')
    await this.typeIntoElementByKey('parseInvite', inviteCode)
    await this.dismissKeyboard()
    await this.scrollToElement('parseInviteButton')
    await this.clickElementByKey('parseInviteButton')

    const result = await this.waitForTextInElement(
      'parseInviteResult',
      'Fed Id',
    )

    // A federation id is the 32-byte hash of the guardian set, rendered hex.
    const federationId = result.replace('Fed Id:', '').trim()
    if (!/^[0-9a-f]{64}$/i.test(federationId)) {
      throw new Error(
        `Expected a 64-character hex federation id, got: "${federationId}"`,
      )
    }

    console.log(`InviteCodeService test passed for federation ${federationId}`)
  }
}
