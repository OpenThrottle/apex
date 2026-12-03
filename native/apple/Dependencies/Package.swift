// swift-tools-version:5.9
// Third-party Swift the SwiftUI app links. `cargo xtask apple-app` runs `swift build` here for the
// macOS app, then compiles the app's own sources against the result (the app itself is plain
// `swiftc`, no Xcode project). Package.resolved pins the exact revisions.
import PackageDescription

let package = Package(
    name: "OpenThrottleDependencies",
    platforms: [.macOS(.v14)],
    products: [.library(name: "OtDependencies", type: .static, targets: ["OtDependencies"])],
    dependencies: [
        // The terminal emulator behind the actions terminal panel (MIT).
        .package(url: "https://github.com/migueldeicaza/SwiftTerm", exact: "1.99.5"),
    ],
    targets: [
        .target(name: "OtDependencies", dependencies: [.product(name: "SwiftTerm", package: "SwiftTerm")]),
    ]
)
