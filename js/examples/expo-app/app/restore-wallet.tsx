import { useEffect, useLayoutEffect } from 'react'
import { BackHandler } from 'react-native'
import { useNavigation } from 'expo-router'
import { model, useDemo } from '../src/model/DemoModel'
import { closeButton, noCloseButton } from '../src/navigation/options'
import { RestoreScreen } from '../src/screens/onboarding/RestoreScreen'

/** Restore over a stored wallet that will not open, from the launch screen. */
export default function RestoreWallet() {
  const navigation = useNavigation()
  const attaching = useDemo().attachesInFlight > 0
  useLayoutEffect(() => {
    navigation.setOptions(
      attaching ? noCloseButton : closeButton(() => model.cancelStuckRestore()),
    )
  }, [navigation, attaching])
  useEffect(() => {
    // Back returns to the launch screen, rather than closing the app's screen mid-restore.
    const subscription = BackHandler.addEventListener(
      'hardwareBackPress',
      () => {
        model.cancelStuckRestore()
        return true
      },
    )
    return () => subscription.remove()
  }, [])
  return <RestoreScreen stuck />
}
