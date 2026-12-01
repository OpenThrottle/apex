// swift-tools-version:6.0
// Throwaway spike harness: transcribe the rendered utterance set with SpeechTranscriber (macOS 26)
// and with SFSpeechRecognizer on-device (the fallback), and print WER and latency per voice.
// Not part of any shipping build. See README.md.
import PackageDescription

let package = Package(
    name: "SpeechSpike",
    platforms: [.macOS("26.0")],
    targets: [
        .executableTarget(
            name: "SpeechSpike",
            path: "Sources/SpeechSpike",
            linkerSettings: [
                // TCC wants a bundle Info.plist with usage strings before it shows a prompt.
                .unsafeFlags(["-Xlinker", "-sectcreate", "-Xlinker", "__TEXT", "-Xlinker", "__info_plist", "-Xlinker", "Info.plist"]),
            ]
        ),
    ]
)
