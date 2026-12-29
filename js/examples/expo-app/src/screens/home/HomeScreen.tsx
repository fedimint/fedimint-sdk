import { useCallback, useRef, useState } from 'react'
import { useFocusEffect } from '@react-navigation/native'
import {
  ActivityIndicator,
  Alert,
  Modal,
  Platform,
  Pressable,
  StatusBar,
  StyleSheet,
  Text,
  View,
} from 'react-native'
import { MenuView } from '@react-native-menu/menu'
import { Icon } from '../../components/Icon'
import {
  FederationStatus_Tags,
  type ActivityItem,
} from '@fedimint/react-native'
import { model, useDemo } from '../../model/DemoModel'
import { Button } from '../../components/Buttons'
import {
  AmountView,
  Caption,
  FailureText,
  toneColors,
} from '../../components/Labels'
import { Card, CardList, Screen } from '../../components/Surfaces'
import { ListRow } from '../../components/Rows'
import { ActivityRow, useHistoryFailure } from '../../components/Activity'
import { FederationStatusStyle } from '../../components/Status'
import { FedimintMark } from '../../components/Brand'
import { Metrics, Palette, Typeface } from '../../theme/tokens'

/** How many recent rows Home shows before "See all". */
const recentCount = 3

/** 04 Home: the balance, the two things to do with it, and the latest history. */
export function HomeScreen({
  receive,
  send,
  showActivity,
  showFederations,
  showFederationDetails,
  showRecovery,
  showRecoveryPhrase,
  showReplaceWallet,
  showOperation,
}: {
  receive: () => void
  send: () => void
  showActivity: () => void
  showFederations: () => void
  showFederationDetails: () => void
  showRecovery: () => void
  showRecoveryPhrase: () => void
  showReplaceWallet: () => void
  showOperation: (item: ActivityItem) => void
}) {
  const state = useDemo()
  const [menuOpen, setMenuOpen] = useState(false)
  /** Where the Android menu hangs: under the button that opens it. */
  const [menuTop, setMenuTop] = useState(0)
  const more = useRef<View>(null)
  // The SDK refuses sends and receives until a recovery is done.
  const recovering =
    state.federationStatus?.tag === FederationStatus_Tags.Recovering

  // Empty (an attach empties it): load it. Otherwise refresh in the background on return, since an
  // invoice made or expired elsewhere moves no balance.
  useFocusEffect(
    useCallback(() => {
      const now = model.getState()
      if (!now.hasFederation) return
      if (now.activityItems.length === 0) model.activity()
      else model.refreshActivity()
    }, [state.attachments]),
  )

  const historyFailure = useHistoryFailure(
    state.failures.activity,
    state.working.has('activity'),
  )
  // Home shows only the newest rows, so a failed pull or a failed refresh both mean they may be
  // stale. Load more's failure is not Home's: it shows none of the older pages.
  const refreshFailure = state.latestActivityFailed
  const emptyFailure = historyFailure ?? refreshFailure
  const staleFailure =
    historyFailure !== undefined && !state.olderActivityFailed
      ? historyFailure
      : refreshFailure

  const switchTo = async (kept: number, usedLast = false) => {
    const failure = await model.switchWallet(kept, usedLast)
    if (!failure) return
    if (!failure.mayOpen)
      return Alert.alert("Couldn't switch wallet", failure.reason)
    Alert.alert('Did you use this wallet last?', failure.reason, [
      { text: 'Open it', onPress: () => switchTo(kept, true) },
      { text: 'Cancel', style: 'cancel' },
    ])
  }

  /**
   * Switch wallet: which kept wallet to open, by when it was kept. Android shows three buttons at
   * most, so there, past two, they come one at a time.
   */
  const showSwitchWallet = (from = 0) => {
    const paged =
      Platform.OS === 'android' && state.keptWallets.length - from > 2
    const shown = state.keptWallets.slice(from, paged ? from + 1 : undefined)
    Alert.alert(
      'Switch wallet?',
      'This wallet is kept on this device, and Switch wallet opens it again. Anything it has under way carries on then.',
      [
        ...shown.map((kept) => ({
          text: `Kept ${new Date(kept).toLocaleString()}`,
          onPress: () => {
            switchTo(kept)
          },
        })),
        ...(paged
          ? [{ text: 'Older', onPress: () => showSwitchWallet(from + 1) }]
          : []),
        { text: 'Cancel', style: 'cancel' as const },
      ],
    )
  }

  const rails = state.capabilities
    ? [
        state.capabilities.lightning ? 'LN' : undefined,
        state.capabilities.ecash ? 'Ecash' : undefined,
        state.capabilities.onchain ? 'Onchain' : undefined,
      ].filter((rail): rail is string => rail !== undefined)
    : []

  return (
    <View style={{ flex: 1 }}>
      <Screen
        topInset
        onRefresh={() => {
          model.refreshBalance()
          model.activity()
        }}
      >
        <View style={styles.header}>
          <FedimintMark width={27} />
          <Text style={[Typeface.headline, { color: Palette.ink, flex: 1 }]}>
            {state.hasFederation
              ? (state.federationName ?? 'Unnamed federation')
              : 'Fedimint'}
          </Text>
          {Platform.OS === 'ios' ? (
            // The system menu: from iOS 26 it opens in Liquid Glass.
            <MenuView
              actions={[
                {
                  id: 'phrase',
                  title: 'Recovery phrase',
                  image: 'key',
                  // Set explicitly: left unset, the library sends 0, which draws the symbol fully
                  // transparent. Black is the menu's label colour.
                  imageColor: '#000000',
                },
                {
                  id: 'replace',
                  title: 'Replace wallet',
                  image: 'arrow.triangle.2.circlepath',
                  imageColor: '#000000',
                },
                ...(state.keptWallets.length > 0
                  ? [
                      {
                        id: 'switch',
                        title: 'Switch wallet',
                        image: 'arrow.left.arrow.right',
                        imageColor: '#000000',
                      },
                    ]
                  : []),
              ]}
              onPressAction={({ nativeEvent }) => {
                if (nativeEvent.event === 'phrase') showRecoveryPhrase()
                if (nativeEvent.event === 'replace') showReplaceWallet()
                if (nativeEvent.event === 'switch') showSwitchWallet()
              }}
            >
              <View accessible accessibilityLabel="More" hitSlop={10}>
                <Icon name="ellipsis.circle" size={20} color={Palette.ink} />
              </View>
            </MenuView>
          ) : (
            <Pressable
              ref={more}
              accessibilityLabel="More"
              hitSlop={10}
              onPress={() =>
                // The menu's modal starts at the top of the screen; Android measures this button
                // from below the status bar.
                more.current?.measureInWindow((_x, y, _width, height) => {
                  const statusBar = StatusBar.currentHeight ?? 0
                  setMenuTop(y + statusBar + height + 8)
                  setMenuOpen(true)
                })
              }
            >
              <Icon name="ellipsis.circle" size={20} color={Palette.ink} />
            </Pressable>
          )}
        </View>

        {state.hasFederation ? (
          <>
            <View style={{ gap: 8 }}>
              <Caption text="Total balance" />
              {state.balanceMsats !== undefined ? (
                <>
                  <AmountView msats={state.balanceMsats} />
                  {/* The amount is the last one that arrived; nothing updates it until a
                      refresh follows the balance again. */}
                  {state.balanceFailure && (
                    <Text
                      selectable
                      style={[Typeface.footnote, { color: Palette.warning }]}
                    >
                      May be out of date: {state.balanceFailure}. Pull down to
                      refresh.
                    </Text>
                  )}
                </>
              ) : state.balanceFailure ? (
                <Text
                  selectable
                  style={[Typeface.footnote, { color: Palette.danger }]}
                >
                  Balance unavailable: {state.balanceFailure}
                </Text>
              ) : (
                <View style={styles.loading}>
                  <Text style={[Typeface.amount, { color: Palette.muted }]}>
                    —
                  </Text>
                  <ActivityIndicator />
                </View>
              )}
              {/* The federation's status and the rails it has, both as the SDK reports them. */}
              <View style={styles.status}>
                <View
                  style={[
                    styles.dot,
                    {
                      backgroundColor:
                        toneColors[
                          FederationStatusStyle.tone(state.federationStatus)
                        ].fg,
                    },
                  ]}
                />
                <Text
                  style={[
                    Typeface.mono('Regular', 13),
                    { color: Palette.muted },
                  ]}
                >
                  {[
                    FederationStatusStyle.label(state.federationStatus),
                    ...rails,
                  ].join(' · ')}
                </Text>
              </View>
            </View>

            {recovering && (
              <Pressable accessibilityRole="button" onPress={showRecovery}>
                <Card padding={0}>
                  <ListRow
                    icon="arrow.clockwise"
                    title="Recovering your funds"
                    subtitle="Sending and receiving open once it's done"
                    trailing={
                      <Icon
                        name="chevron.right"
                        size={13}
                        weight="semibold"
                        color={Palette.muted}
                      />
                    }
                  />
                </Card>
              </Pressable>
            )}

            <View style={styles.actions}>
              <Button
                title="Receive"
                icon="arrow.down.left"
                disabled={recovering}
                onPress={receive}
                style={{ flex: 1 }}
              />
              <Button
                title="Send"
                icon="arrow.up.right"
                kind="secondary"
                disabled={recovering}
                onPress={send}
                style={{ flex: 1 }}
              />
            </View>

            <Button
              title="Federation details"
              icon="building.columns"
              kind="secondary"
              onPress={showFederationDetails}
            />

            <View style={{ gap: Metrics.gap }}>
              <View style={styles.recentHeader}>
                <Caption text="Recent activity" />
                <Pressable
                  accessibilityRole="button"
                  onPress={showActivity}
                  hitSlop={8}
                >
                  <Text
                    style={[
                      Typeface.geist('Medium', 15),
                      { color: Palette.primary },
                    ]}
                  >
                    See all
                  </Text>
                </Pressable>
              </View>
              {state.activityItems.length === 0 ? (
                <Card padding={20}>
                  {/* Not "No activity yet." when the history did not load: nothing is known
                      about it then. A pull, as on Activity, loads it again. */}
                  {emptyFailure !== undefined ? (
                    <Text
                      selectable
                      style={[Typeface.callout, { color: Palette.danger }]}
                    >
                      Couldn't load the history: {emptyFailure}. Pull down to
                      try again.
                    </Text>
                  ) : (
                    <Text style={[Typeface.callout, { color: Palette.muted }]}>
                      No activity yet. Receive something to get started.
                    </Text>
                  )}
                </Card>
              ) : (
                <CardList>
                  {state.activityItems.slice(0, recentCount).map((item) => (
                    <Pressable
                      key={item.operationId}
                      accessibilityRole="button"
                      onPress={() => showOperation(item)}
                    >
                      <ActivityRow item={item} />
                    </Pressable>
                  ))}
                </CardList>
              )}
              {/* Under the rows it leaves possibly out of date. */}
              {state.activityItems.length > 0 && staleFailure !== undefined && (
                <FailureText
                  text={`Couldn't load the history: ${staleFailure}. Pull down to try again.`}
                />
              )}
            </View>
          </>
        ) : (
          // Before any federation is joined there is nothing to hold a balance in.
          <Card padding={20} style={{ gap: Metrics.gap }}>
            <Text style={[Typeface.headline, { color: Palette.ink }]}>
              Join a federation to start
            </Text>
            <Text style={[Typeface.callout, { color: Palette.muted }]}>
              A federation holds your bitcoin and issues ecash. Paste an invite
              code from its guardians to join.
            </Text>
            <Button
              title="Join a federation"
              onPress={showFederations}
              style={{ marginTop: 4 }}
            />
          </Card>
        )}
      </Screen>

      {/* Android's menu. A modal, so it covers the tab bar too: any touch outside it, or the back
          button, closes it. */}
      <Modal
        transparent
        statusBarTranslucent
        animationType="none"
        visible={menuOpen}
        onRequestClose={() => setMenuOpen(false)}
      >
        <Pressable
          style={StyleSheet.absoluteFill}
          onPress={() => setMenuOpen(false)}
        >
          <View style={[styles.menu, { top: menuTop }]}>
            <Pressable
              style={styles.menuItem}
              onPress={() => {
                setMenuOpen(false)
                showRecoveryPhrase()
              }}
            >
              <Text style={[Typeface.body, { color: Palette.ink }]}>
                Recovery phrase
              </Text>
              <Icon name="key" color={Palette.ink} />
            </Pressable>
            <Pressable
              style={styles.menuItem}
              onPress={() => {
                setMenuOpen(false)
                showReplaceWallet()
              }}
            >
              <Text style={[Typeface.body, { color: Palette.ink }]}>
                Replace wallet
              </Text>
              <Icon name="arrow.triangle.2.circlepath" color={Palette.ink} />
            </Pressable>
            {state.keptWallets.length > 0 && (
              <Pressable
                style={styles.menuItem}
                onPress={() => {
                  setMenuOpen(false)
                  showSwitchWallet()
                }}
              >
                <Text style={[Typeface.body, { color: Palette.ink }]}>
                  Switch wallet
                </Text>
                <Icon name="arrow.left.arrow.right" color={Palette.ink} />
              </Pressable>
            )}
          </View>
        </Pressable>
      </Modal>
    </View>
  )
}

const styles = StyleSheet.create({
  header: { flexDirection: 'row', alignItems: 'center', gap: 8 },
  loading: { flexDirection: 'row', alignItems: 'center', gap: 8 },
  status: { flexDirection: 'row', alignItems: 'center', gap: 8 },
  dot: { width: 7, height: 7, borderRadius: 3.5 },
  actions: { flexDirection: 'row', gap: Metrics.gap },
  recentHeader: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
  },
  menu: {
    position: 'absolute',
    right: Metrics.screenPadding,
    minWidth: 220,
    backgroundColor: Palette.surface,
    borderRadius: 14,
    paddingVertical: 4,
    shadowColor: '#000',
    shadowOpacity: 0.15,
    shadowRadius: 20,
    shadowOffset: { width: 0, height: 8 },
    elevation: 8,
  },
  menuItem: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    paddingHorizontal: 16,
    paddingVertical: 12,
  },
})
