// swift-tools-version:5.9
// Lets Xcode open native/ as a package for SwiftUI Previews (File > Open native/Package.swift). The
// shipping build is still `cargo xtask apple-app`; this is not used by it. Run
// `cargo build -p ot-ffi` first: the package links target.noindex/debug/libot_ffi.a.
import PackageDescription

let package = Package(
    name: "OpenThrottle",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [.library(name: "OpenThrottleUI", targets: ["OpenThrottleUI"])],
    dependencies: [
        // Keep in step with apple/Dependencies/Package.swift: the macOS terminal panel draws with it.
        .package(url: "https://github.com/migueldeicaza/SwiftTerm", exact: "1.99.5"),
    ],
    targets: [
        .target(name: "ot_ffiFFI", path: "apple/FFI", publicHeadersPath: "include"),
        .target(
            name: "OpenThrottleUI",
            dependencies: ["ot_ffiFFI", .product(name: "SwiftTerm", package: "SwiftTerm", condition: .when(platforms: [.macOS]))],
            path: ".",
            exclude: ["Package.swift", "apple/App", "apple/FFI", "apple/Dependencies", "smoke", "generated/OtFfi/ot_ffiFFI.h", "generated/OtFfi/ot_ffiFFI.modulemap", "README.md"],
            sources: ["apple/Shared", "generated/OtFfi/ot_ffi.swift"],
            linkerSettings: [.unsafeFlags(["-L../target.noindex/debug", "-lot_ffi"])]
        ),
    ]
)
