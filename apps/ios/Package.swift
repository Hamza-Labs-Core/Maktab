// swift-tools-version: 6.0
import PackageDescription

// Everything of the app that does not need a screen, so `swift test` can run it on a Mac.
// `scripts/mobile/build-ios.sh` makes the two parts that come out of Rust: the library in
// Artifacts and its Swift interface in Generated.
let package = Package(
    name: "MaktabMobile",
    defaultLocalization: "en",
    platforms: [.iOS("17.4"), .macOS("14.4")],
    products: [
        .library(name: "MaktabKit", targets: ["MaktabKit", "MaktabMobile"]),
        // The Share Extension gets this one alone. It must never depend on the core.
        .library(name: "InboxKit", targets: ["InboxKit"]),
    ],
    targets: [
        .binaryTarget(name: "MaktabMobileFFI", path: "Artifacts/MaktabMobileFFI.xcframework"),
        .target(name: "MaktabMobile", dependencies: ["MaktabMobileFFI"], path: "Generated"),
        .target(name: "InboxKit"),
        .target(
            name: "MaktabKit",
            dependencies: ["InboxKit", "MaktabMobile", "MaktabMobileFFI"],
            resources: [.process("Resources")]
        ),
        .testTarget(name: "MaktabMobileTests", dependencies: ["InboxKit", "MaktabKit", "MaktabMobile"]),
    ],
    swiftLanguageModes: [.v6]
)
