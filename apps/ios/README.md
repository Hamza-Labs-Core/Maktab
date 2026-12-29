# Maktab for iPhone and iPad

One Rust core, `crates/maktab-mobile-core`, opens, draws and changes the documents. This folder is what
the system needs around it.

| Part | What it is |
| --- | --- |
| `Sources/MaktabKit` | The actor that owns the core, the tile provider, the view model, words in both languages |
| `Sources/InboxKit` | The sealed inbox between the Share Extension and the app. It knows nothing of the core |
| `App/Maktab` | The app: SwiftUI screens and a UIKit canvas |
| `App/ShareExtension` | Takes files from other apps, 64 KiB at a time, and seals them |
| `App/project.yml` | The Xcode project. [XcodeGen](https://github.com/yonaskolb/XcodeGen) writes it |

## Build

On a Mac with Xcode 16.4 or newer, Rust and XcodeGen:

```sh
rustup target add aarch64-apple-ios aarch64-apple-ios-sim
scripts/mobile/build-ios.sh             # the core and its Swift bindings
(cd apps/ios && swift test)             # everything that needs no screen
(cd apps/ios/App && xcodegen && open Maktab.xcodeproj)
```

A device needs a team in Xcode, and the app group, the Keychain group and the associated domains of
`project.yml` in the account of that team.

## Rules

- Only `CoreActor` touches objects of Rust. What it returns is `Sendable`.
- A `PixelLease` gives its pixels back when it goes. Core Graphics owns it while a tile is shown.
- The extension depends on `InboxKit` alone. CI looks for symbols of the core in it.
- The paper has physical coordinates. Only the bars and lists turn round for Arabic.
