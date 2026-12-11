# @fedimint/react-native-bindings

The `#[uniffi::export]` API of `rust/fedimint-sdk`, generated for React Native by
`uniffi-bindgen-react-native`. It imports `@ubjs/core` at run time for the JSI/turbo-module
runtime the generated code plugs into.

Most apps should use `@fedimint/react-native` instead, which wraps this package's generated
classes and functions with a more convenient API. That package has this one as a peer
dependency: install both, at the same version, so that React Native links the native module.

This package has fedimint's v2 modules only. It is also published as
`@fedimint/react-native-bindings-legacy-compat`, with the v1 modules as well, and as
`@fedimint/react-native-bindings-omni`, with every module and every optional feature of the SDK.
`@fedimint/react-native` imports the bindings by the name `@fedimint/react-native-bindings`, so
install another flavor under that name:

```bash
npm install @fedimint/react-native@<version> \
  @fedimint/react-native-bindings@npm:@fedimint/react-native-bindings-omni@<version>
```

## Native libraries

The package carries its native libraries: `libfedimint_sdk.so` per ABI under
`android/src/main/jniLibs/`, and `FedimintReactNativeBindingsFramework.xcframework` for iOS.
Nothing is downloaded or built when the package is installed.

## Supported ABIs

- Android: `arm64-v8a`, `x86_64`.
- iOS: device (`aarch64-apple-ios`), arm64 simulator (`aarch64-apple-ios-sim`), x86_64 simulator.
