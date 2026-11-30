// swift-tools-version:5.9
// Lets Xcode open native/ as a package for SwiftUI Previews (File > Open native/Package.swift). The
// shipping build is still `cargo xtask apple-app`; this is not used by it. Run
// `cargo build -p ot-ffi` first: the package links target/debug/libot_ffi.a.
import PackageDescription

let package = Package(
    name: "OpenThrottle",
    platforms: [.macOS(.v14), .iOS(.v17)],
    products: [.library(name: "OpenThrottleUI", targets: ["OpenThrottleUI"])],
    targets: [
        .target(name: "ot_ffiFFI", path: "apple/FFI", publicHeadersPath: "include"),
        .target(
            name: "OpenThrottleUI",
            dependencies: ["ot_ffiFFI"],
            path: ".",
            exclude: ["Package.swift", "apple/App", "apple/FFI", "smoke", "generated/OtFfi/ot_ffiFFI.h", "generated/OtFfi/ot_ffiFFI.modulemap", "README.md"],
            sources: ["apple/Shared", "generated/OtFfi/ot_ffi.swift"],
            linkerSettings: [.unsafeFlags(["-L../target/debug", "-lot_ffi"])]
        ),
    ]
)
