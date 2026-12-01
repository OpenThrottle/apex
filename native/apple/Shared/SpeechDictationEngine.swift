// On-device dictation for the chat composer: app-core's `DictationEngine` over Apple's
// SpeechAnalyzer + SpeechTranscriber (macOS 26 / iOS 26), with AVAudioEngine capturing the mic.
//
// app-core owns the session state; this file only turns audio into text. Each `start` opens one
// session: it asks for the microphone, checks the speech model is installed, then streams the mic
// into the analyzer. Every result is reported through the sink as the whole transcript so far
// (finalized text plus the volatile tail), `stop` finalizes and reports `finished`, `cancel` drops
// everything. Nothing here logs the transcript.
//
// A session never downloads the model: app-core starts one only once `checkModel` says the model
// is installed, and Settings › Dictation downloads it through `installModel`.
//
// Screenshots and demos: `OT_DICTATION_FAKE_MODEL` pretends the model is missing, whatever the
// device has. `missing` then downloads it in a few seconds, `fail` fails the download, and `stuck`
// stops it at 40%. Sessions still need the real model.
//
// Below macOS 26 / iOS 26 there is no engine (`makeDictationEngine()` returns nil) and app-core
// hides the control: the spike (OT task 01a22f57-cf37) chose no SFSpeechRecognizer fallback.

import AVFoundation
import Foundation
import Speech

/// The platform's dictation engine, or nil where on-device SpeechTranscriber is unavailable.
func makeDictationEngine() -> DictationEngine? {
    if #available(macOS 26.0, iOS 26.0, *), SpeechTranscriber.isAvailable {
        return SpeechDictationEngine()
    }
    return nil
}

@available(macOS 26.0, iOS 26.0, *)
final class SpeechDictationEngine: DictationEngine, @unchecked Sendable {
    private let lock = NSLock()
    private var current: DictationSession?

    func start(session: UInt64, sink: DictationSink) {
        let next = DictationSession(id: session, sink: sink)
        let previous = lock.withLock { () -> DictationSession? in
            defer { current = next }
            return current
        }
        // app-core never overlaps sessions, but a stale one must not keep the mic.
        previous?.cancel()
        next.begin()
    }

    func stop(session: UInt64) {
        self.session(session)?.finish()
    }

    func cancel(session: UInt64) {
        let found = lock.withLock { () -> DictationSession? in
            guard let current, current.id == session else { return nil }
            self.current = nil
            return current
        }
        found?.cancel()
    }

    private func session(_ id: UInt64) -> DictationSession? {
        lock.withLock { current?.id == id ? current : nil }
    }

    // MARK: The speech model

    /// `OT_DICTATION_FAKE_MODEL`, read once (see the header).
    private static let fakeModel = ProcessInfo.processInfo.environment["OT_DICTATION_FAKE_MODEL"]
    private var fakeInstalled = false

    /// Where the model stands. `AssetInventory.status` is the only reliable signal: on macOS 26.6
    /// `installedLocales` listed a locale before its model was downloaded, and
    /// `assetInstallationRequest` still returned a request once it was installed (OT plan 60ef2bf5).
    func checkModel(sink: ModelSink) {
        if Self.fakeModel != nil {
            let installed = lock.withLock { fakeInstalled }
            sink.status(availability: installed ? .installed : .notInstalled, language: Self.languageName(Locale(identifier: "en-US")))
            return
        }
        Task {
            let (transcriber, locale) = await Self.transcriber()
            let status = await AssetInventory.status(forModules: [transcriber])
            sink.status(availability: Self.availability(status), language: Self.languageName(locale))
        }
    }

    /// Download and install the model, reporting progress, then where it stands.
    func installModel(sink: ModelSink) {
        if let fake = Self.fakeModel {
            fakeInstall(fake, sink: sink)
            return
        }
        Task {
            let (transcriber, locale) = await Self.transcriber()
            do {
                if let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber]) {
                    // 0 until the platform knows more: draw a spinner rather than "0%".
                    let observation = request.progress.observe(\.fractionCompleted, options: [.initial]) { progress, _ in
                        let fraction = progress.fractionCompleted
                        sink.progress(fraction: fraction > 0 ? fraction : nil)
                    }
                    defer { observation.invalidate() }
                    try await request.downloadAndInstall()
                }
                let status = await AssetInventory.status(forModules: [transcriber])
                sink.status(availability: Self.availability(status), language: Self.languageName(locale))
            } catch {
                sink.failed(message: error.localizedDescription)
            }
        }
    }

    private func fakeInstall(_ mode: String, sink: ModelSink) {
        Task {
            sink.progress(fraction: nil)
            for step in 1...4 {
                try? await Task.sleep(for: .milliseconds(700))
                sink.progress(fraction: Double(step) * 0.2)
                if mode == "stuck", step == 2 { return }
            }
            try? await Task.sleep(for: .milliseconds(700))
            if mode == "fail" {
                sink.failed(message: "The network connection was lost.")
            } else {
                lock.withLock { fakeInstalled = true }
                sink.status(availability: .installed, language: Self.languageName(Locale(identifier: "en-US")))
            }
        }
    }

    /// The transcriber a session uses, for the device's language (English when it has none).
    static func transcriber() async -> (SpeechTranscriber, Locale) {
        let locale = await SpeechTranscriber.supportedLocale(equivalentTo: Locale.current)
            ?? Locale(identifier: "en-US")
        let transcriber = SpeechTranscriber(
            locale: locale, transcriptionOptions: [],
            reportingOptions: [.volatileResults], attributeOptions: []
        )
        return (transcriber, locale)
    }

    private static func availability(_ status: AssetInventory.Status) -> ModelAvailability {
        switch status {
        case .installed: .installed
        case .unsupported: .unsupported
        // Supported but missing, or the OS is already fetching it: either way not usable yet.
        default: .notInstalled
        }
    }

    private static func languageName(_ locale: Locale) -> String? {
        Locale.current.localizedString(forIdentifier: locale.identifier)
    }
}

enum DictationFailure: LocalizedError {
    case microphoneDenied
    case noMicrophone
    case unsupportedAudio
    case modelMissing

    var errorDescription: String? {
        switch self {
        case .microphoneDenied:
            #if os(macOS)
                "Microphone access is off. Turn it on for OpenThrottle in System Settings › Privacy & Security › Microphone."
            #else
                "Microphone access is off. Turn it on in Settings › OpenThrottle."
            #endif
        case .noMicrophone: "No microphone is available."
        case .unsupportedAudio: "The microphone's audio format is not supported for dictation."
        case .modelMissing: "The speech model is not installed. Download it in Settings › Dictation."
        }
    }
}

/// One dictation session, from `begin` to `finished`, `failed` or a cancel.
@available(macOS 26.0, iOS 26.0, *)
private final class DictationSession: @unchecked Sendable {
    let id: UInt64
    private let sink: DictationSink
    private let lock = NSLock()
    private let audio = AVAudioEngine()
    private var analyzer: SpeechAnalyzer?
    private var input: AsyncStream<AnalyzerInput>.Continuation?
    private var task: Task<Void, Never>?
    private var finishRequested = false
    private var cancelled = false
    private var over = false
    private var observers: [NSObjectProtocol] = []

    init(id: UInt64, sink: DictationSink) {
        self.id = id
        self.sink = sink
    }

    func begin() {
        task = Task { [self] in await run() }
    }

    /// Stop listening and deliver the final transcript.
    func finish() {
        let analyzer = lock.withLock { () -> SpeechAnalyzer? in
            finishRequested = true
            return self.analyzer
        }
        stopAudio()
        // Before the analyzer exists, `run` sees `finishRequested` and finishes itself.
        guard let analyzer else { return }
        Task {
            do { try await analyzer.finalizeAndFinishThroughEndOfInput() } catch { report(error) }
        }
    }

    /// Stop listening and report nothing more.
    func cancel() {
        let analyzer = lock.withLock { () -> SpeechAnalyzer? in
            cancelled = true
            return self.analyzer
        }
        stopAudio()
        task?.cancel()
        if let analyzer { Task { await analyzer.cancelAndFinishNow() } }
    }

    private func run() async {
        do {
            guard await AVAudioApplication.requestRecordPermission() else {
                throw DictationFailure.microphoneDenied
            }
            let (transcriber, _) = await SpeechDictationEngine.transcriber()
            // app-core only starts a session once the model is installed; this is the backstop for
            // a model the OS removed since the last check.
            guard await AssetInventory.status(forModules: [transcriber]) == .installed else {
                throw DictationFailure.modelMissing
            }
            guard let format = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber]) else {
                throw DictationFailure.unsupportedAudio
            }
            let analyzer = SpeechAnalyzer(modules: [transcriber])
            let (stream, input) = AsyncStream<AnalyzerInput>.makeStream()
            let proceed = lock.withLock { () -> Bool in
                guard !cancelled else { return false }
                self.analyzer = analyzer
                self.input = input
                return true
            }
            guard proceed else { return }
            try startAudio(into: input, format: format)
            try await analyzer.start(inputSequence: stream)
            if lock.withLock({ finishRequested }) { finish() }

            var finalized = ""
            for try await result in transcriber.results {
                let text = String(result.text.characters)
                if result.isFinal {
                    finalized += text
                    report { $0.partial(text: Self.tidy(finalized)) }
                } else {
                    report { $0.partial(text: Self.tidy(finalized + text)) }
                }
            }
            stopAudio()
            report(ending: true) { $0.finished(text: Self.tidy(finalized)) }
        } catch {
            stopAudio()
            report(error)
        }
    }

    private static func tidy(_ text: String) -> String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func report(_ error: Error) {
        report(ending: true) { $0.failed(message: error.localizedDescription) }
    }

    /// Tell app-core, unless the session was cancelled or already ended. `ending` reports end it.
    private func report(ending: Bool = false, _ send: (DictationSink) -> Void) {
        let quiet = lock.withLock { () -> Bool in
            defer { if ending { over = true } }
            return cancelled || over
        }
        guard !quiet else { return }
        send(sink)
    }

    // MARK: Audio

    private func startAudio(into input: AsyncStream<AnalyzerInput>.Continuation, format: AVAudioFormat) throws {
        #if os(iOS)
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.record, mode: .measurement, options: .duckOthers)
            try session.setActive(true, options: .notifyOthersOnDeactivation)
            // A call or Siri takes the mic: keep what was said and end the session.
            observers.append(NotificationCenter.default.addObserver(
                forName: AVAudioSession.interruptionNotification, object: session, queue: nil
            ) { [weak self] note in
                let type = (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt)
                    .flatMap(AVAudioSession.InterruptionType.init(rawValue:))
                if type == .began { self?.finish() }
            })
        #endif
        // The input device changed (a headset unplugged): the tap's format is stale, so finish.
        observers.append(NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: audio, queue: nil
        ) { [weak self] _ in self?.finish() })

        let node = audio.inputNode
        let micFormat = node.outputFormat(forBus: 0)
        guard micFormat.sampleRate > 0, micFormat.channelCount > 0 else { throw DictationFailure.noMicrophone }
        guard let converter = AVAudioConverter(from: micFormat, to: format) else {
            throw DictationFailure.unsupportedAudio
        }
        node.installTap(onBus: 0, bufferSize: 4096, format: micFormat) { buffer, _ in
            guard let converted = Self.convert(buffer, with: converter, to: format) else { return }
            input.yield(AnalyzerInput(buffer: converted))
        }
        audio.prepare()
        try audio.start()
    }

    private func stopAudio() {
        let (input, observers) = lock.withLock { () -> (AsyncStream<AnalyzerInput>.Continuation?, [NSObjectProtocol]) in
            defer { self.input = nil; self.observers = [] }
            return (self.input, self.observers)
        }
        observers.forEach(NotificationCenter.default.removeObserver)
        if audio.isRunning {
            audio.inputNode.removeTap(onBus: 0)
            audio.stop()
        }
        input?.finish()
        #if os(iOS)
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        #endif
    }

    private static func convert(
        _ buffer: AVAudioPCMBuffer, with converter: AVAudioConverter, to format: AVAudioFormat
    ) -> AVAudioPCMBuffer? {
        if buffer.format == format { return buffer }
        let ratio = format.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount((Double(buffer.frameLength) * ratio).rounded(.up)) + 1
        guard let out = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { return nil }
        var consumed = false
        var error: NSError?
        converter.convert(to: out, error: &error) { _, status in
            if consumed {
                status.pointee = .noDataNow
                return nil
            }
            consumed = true
            status.pointee = .haveData
            return buffer
        }
        return error == nil && out.frameLength > 0 ? out : nil
    }
}
