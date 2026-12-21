import { requireNativeModule } from 'expo'

/** Device-owner authentication and the ecash copy, which no library the app uses offers. */
export const FedimintDemo = requireNativeModule<{
  /** Resolves `ok`, or `unavailable` on a device with no passcode; rejects when declined. */
  confirmOwner(reason: string): Promise<'ok' | 'unavailable'>
  /**
   * Copies `value`. iOS keeps it on this device and expires it after `lifetime` seconds. Android
   * only marks it sensitive, which hides its preview, and clears it once the app has focus again
   * after `lifetime`: best effort, with no promise it stays on the device.
   */
  copyBearer(value: string, lifetime: number): Promise<void>
}>('FedimintDemo')
