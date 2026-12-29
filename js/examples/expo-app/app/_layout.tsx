import { useCallback, useEffect, useState } from 'react'
import {
  ActivityIndicator,
  Alert,
  Platform,
  StatusBar,
  StyleSheet,
  Text,
  View,
} from 'react-native'
import { Stack } from 'expo-router'
import { ThemeProvider } from '@react-navigation/native'
import { model, useDemo } from '../src/model/DemoModel'
import { FedimintLogoOnDark } from '../src/components/Brand'
import { Button } from '../src/components/Buttons'
import { reason } from '../src/model/errors'
import { stackOptions, theme } from '../src/navigation/options'
import { Metrics, Palette, Typeface } from '../src/theme/tokens'

function twoWalletsText(same?: boolean): string {
  if (same)
    return "Two copies of one wallet are on this device: this version's, and one from the previous version of the app.\n\nChoose the one you used last. The other is kept on this device, out of iCloud backups, but stays closed: an older copy could spend ecash twice."
  if (same === undefined)
    return "Two wallets are on this device: this version's, and one from the previous version of the app. They can't be compared, as one won't open now.\n\nIf both have the same recovery phrase, open only the one you used last: an older copy could spend ecash twice. The other is kept on this device, out of iCloud backups."
  return "Two wallets are on this device: this version's, and one from the previous version of the app.\n\nChoose the one to open. The other is kept on this device, out of iCloud backups, and Switch wallet in the wallet's menu opens it later."
}

/**
 * Shown while a wallet left by an earlier launch is reopened, so the first frame is not a
 * Welcome screen offering to create a wallet that already exists.
 */
function LaunchScreen({
  failure,
  retry,
  restore,
  openKept,
  choose,
  sameWallet,
  previousKept,
}: {
  failure?: string
  retry: () => void
  restore?: () => void
  /** Set while a stored wallet will not open and another is kept. */
  openKept?: () => void
  /** Set while two wallets wait for the owner to pick one: `legacy` for the previous version's. */
  choose?: (legacy: boolean) => void
  /** Whether those two are copies of one wallet, if it is known. */
  sameWallet?: boolean
  /** Whether a wallet kept earlier is, or may be, a copy of the previous version's. */
  previousKept?: boolean
}) {
  return (
    <View style={styles.launch}>
      <FedimintLogoOnDark height={32} />
      {choose && failure === undefined ? (
        <View style={styles.launchFailure}>
          <Text selectable style={[Typeface.callout, styles.onDark]}>
            {twoWalletsText(sameWallet)}
            {previousKept &&
              "\n\nA wallet kept on this device earlier has, or may have, the previous version's recovery phrase too: open the previous version's only if you used it after that one."}
          </Text>
          <Button
            title="Open this version's wallet"
            kind="primaryOnDark"
            onPress={() => choose(false)}
          />
          <Button
            title="Open the previous version's"
            kind="secondaryOnDark"
            onPress={() => choose(true)}
          />
        </View>
      ) : failure === undefined ? (
        <ActivityIndicator color="#FFFFFF" />
      ) : (
        <View style={styles.launchFailure}>
          <Text selectable style={[Typeface.callout, styles.onDark]}>
            {failure}
          </Text>
          <Button title="Try again" kind="primaryOnDark" onPress={retry} />
          {openKept && (
            <Button
              title="Open the other wallet"
              kind="secondaryOnDark"
              onPress={openKept}
            />
          )}
          {restore && (
            <>
              <Button
                title="Restore from recovery phrase"
                kind="secondaryOnDark"
                onPress={restore}
              />
              <Text style={[Typeface.footnote, styles.onDark, styles.hint]}>
                This wallet stays on this device. Restoring needs its recovery
                phrase and the invite links of the federations it joined:
                joining them again recovers the ecash it can, not its history or
                payments still under way.
              </Text>
            </>
          )}
        </View>
      )}
    </View>
  )
}

/**
 * The root: picks the stage the app is in. Reopening a stored wallet, onboarding, the backup
 * step right after creation, or the wallet itself, each a route group behind a guard.
 */
export default function RootLayout() {
  const state = useDemo()
  /** Whether an earlier launch left a wallet behind, read once at launch. */
  const [reopening, setReopening] = useState<boolean>()
  /** Why the launch stopped before onboarding: a wallet could not be moved into place. */
  const [launchFailure, setLaunchFailure] = useState<string>()
  /** Whether another wallet is being opened in place of a stuck one: a spinner meanwhile. */
  const [openingKept, setOpeningKept] = useState(false)
  const attaching = model.isAttaching

  const launch = useCallback(() => {
    setLaunchFailure(undefined)
    // A launch's own screen, with its spinner, until it decides: never a Try again meanwhile.
    setReopening(undefined)
    model.start().then(
      (stored) => {
        setReopening(stored)
        if (!stored || model.getState().twoWallets) return
        // Never a phrase: on Android, words from a Restore abandoned before the back button
        // closed the app outlive the remount, and would turn this reopen into a restore.
        model.setRestoreWords('')
        model.openWallet(true)
      },
      (error) => setLaunchFailure(reason(error)),
    )
  }, [])

  const choose = useCallback(
    (legacy: boolean) => {
      // The spinner meanwhile, not onboarding: nothing is opening until the launch runs again.
      setReopening(undefined)
      model
        .chooseWallet(legacy)
        .then(launch, (error) => setLaunchFailure(reason(error)))
    },
    [launch],
  )

  const openKept = (chosen?: number) => {
    setOpeningKept(true)
    model.openKeptWallet(chosen).then(({ switched, ask }) => {
      setOpeningKept(false)
      if (switched) launch()
      if (ask) askUsedLast(ask)
    })
  }

  /** Android shows three buttons at most, so there, past two wallets, they come one at a time. */
  const askUsedLast = (ask: number[]) => {
    const paged = Platform.OS === 'android' && ask.length > 2
    Alert.alert(
      'Which wallet did you use last?',
      "These may be older copies of one another, or of the wallet that won't open. Open one only if it's the copy you used last: an older copy could spend ecash twice.",
      [
        ...ask.slice(0, paged ? 1 : undefined).map((kept) => ({
          text: `Kept ${new Date(kept).toLocaleString()}`,
          onPress: () => openKept(kept),
        })),
        ...(paged
          ? [{ text: 'Older', onPress: () => askUsedLast(ask.slice(1)) }]
          : []),
        { text: 'Cancel', style: 'cancel' as const },
      ],
    )
  }

  useEffect(() => {
    // On Android the back button remounts the root while the JS runtime and its open wallet
    // carry on: opening that wallet again would be refused as storage in use. A Restore up over
    // a stuck wallet carries on too: a launch would undo it midway.
    const { hasSdk, restoringStuck } = model.getState()
    if (hasSdk || restoringStuck) return
    launch()
  }, [launch])

  useEffect(() => {
    // An open from onboarding that a remount carried over, and that failed: back to onboarding.
    if (!attaching && !state.hasSdk && reopening && !state.twoWallets)
      setReopening(false)
  }, [attaching, state.hasSdk, reopening, state.twoWallets])

  const backingUp = state.hasSdk && !state.backedUp
  // A stored wallet out of place or not opening: onboarding would only meet it.
  const stuck =
    state.replaceLeftOver ??
    (state.reopenFailure &&
      `Your wallet is still on this device, but it couldn't be opened.\n\n${state.reopenFailure}`)
  const held = !state.hasSdk && stuck !== undefined
  const onboarding = !state.hasSdk && reopening === false && !held
  const restoringStuck = held && state.restoringStuck

  return (
    <ThemeProvider value={theme}>
      <StatusBar barStyle={state.hasSdk ? 'dark-content' : 'light-content'} />
      {!restoringStuck && (held || (!state.hasSdk && reopening !== false)) ? (
        <LaunchScreen
          failure={openingKept ? undefined : (stuck ?? launchFailure)}
          retry={launch}
          // Only over a wallet that will not open, once a Try again has failed too.
          restore={
            state.replaceLeftOver === undefined &&
            state.reopenFailure !== undefined &&
            state.reopenTries >= 2
              ? () => model.startStuckRestore()
              : undefined
          }
          openKept={
            state.replaceLeftOver === undefined &&
            state.reopenFailure !== undefined &&
            state.keptWallets.length > 0
              ? () => openKept()
              : undefined
          }
          choose={state.twoWallets ? choose : undefined}
          sameWallet={state.sameWallet}
          previousKept={state.previousKept}
        />
      ) : (
        <Stack screenOptions={{ headerShown: false, animation: 'none' }}>
          <Stack.Protected guard={restoringStuck}>
            <Stack.Screen
              name="restore-wallet"
              options={{ ...stackOptions, headerShown: true, title: 'Restore' }}
            />
          </Stack.Protected>
          <Stack.Protected guard={onboarding}>
            <Stack.Screen name="(onboarding)" />
          </Stack.Protected>
          <Stack.Protected guard={backingUp}>
            <Stack.Screen name="(backup)" />
          </Stack.Protected>
          <Stack.Protected guard={state.hasSdk && !backingUp}>
            <Stack.Screen name="(main)" />
          </Stack.Protected>
        </Stack>
      )}
    </ThemeProvider>
  )
}

const styles = StyleSheet.create({
  launch: {
    flex: 1,
    backgroundColor: Palette.navy,
    alignItems: 'center',
    justifyContent: 'center',
    gap: Metrics.sectionGap,
  },
  launchFailure: {
    alignSelf: 'stretch',
    gap: Metrics.gap,
    paddingHorizontal: Metrics.screenPadding,
  },
  onDark: { color: '#FFFFFF', textAlign: 'center' },
  hint: { opacity: 0.75 },
})
