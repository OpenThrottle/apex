// The C face of the SwiftUI app's dictation engine, for the Dioxus app (which has no Swift side).
// `build.rs` compiles this file together with `native/apple/Shared/SpeechDictationEngine.swift`
// into a static library on macOS. That engine is written against the UniFFI protocol and sink;
// here the same two names are declared over a C callback, so one engine serves both apps.

import Foundation

/// What the engine source expects UniFFI to have generated.
protocol DictationEngine: AnyObject, Sendable {
    func start(session: UInt64, sink: DictationSink)
    func stop(session: UInt64)
    func cancel(session: UInt64)
    func checkModel(sink: ModelSink)
    func installModel(sink: ModelSink)
}

/// What the engine says about its speech model, as UniFFI generates it.
enum ModelAvailability {
    case notInstalled, installed, unsupported
}

/// Rust's report callback `(session, kind, text)`: 0 partial, 1 finished, 2 failed.
public typealias DictationReport = @convention(c) (UInt64, UInt8, UnsafePointer<CChar>) -> Void

final class DictationSink: @unchecked Sendable {
    private let session: UInt64
    private let report: DictationReport

    init(session: UInt64, report: DictationReport) {
        self.session = session
        self.report = report
    }

    func partial(text: String) { send(0, text) }
    func finished(text: String) { send(1, text) }
    func failed(message: String) { send(2, message) }

    private func send(_ kind: UInt8, _ text: String) {
        text.withCString { report(session, kind, $0) }
    }
}

/// Rust's speech-model callback `(request, kind, value, text)`: kind 0 is where the model stands
/// (`value` 0 not installed, 1 installed, 2 unsupported; `text` the language or null), 1 a
/// download's progress (`value` 0...1, NaN when unknown), 2 a failure (`text` the message).
public typealias ModelReport = @convention(c) (UInt64, UInt8, Double, UnsafePointer<CChar>?) -> Void

final class ModelSink: @unchecked Sendable {
    private let request: UInt64
    private let report: ModelReport

    init(request: UInt64, report: ModelReport) {
        self.request = request
        self.report = report
    }

    func status(availability: ModelAvailability, language: String?) {
        let value: Double = switch availability {
        case .notInstalled: 0
        case .installed: 1
        case .unsupported: 2
        }
        send(0, value, language)
    }

    func progress(fraction: Double?) { send(1, fraction ?? .nan, nil) }
    func failed(message: String) { send(2, 0, message) }

    private func send(_ kind: UInt8, _ value: Double, _ text: String?) {
        if let text {
            text.withCString { report(request, kind, value, $0) }
        } else {
            report(request, kind, value, nil)
        }
    }
}

nonisolated(unsafe) private var engine: DictationEngine?
nonisolated(unsafe) private var report: DictationReport?
nonisolated(unsafe) private var modelReport: ModelReport?
private let lock = NSLock()

/// Make the engine and remember where results go. False where there is no on-device engine
/// (below macOS 26), and then nothing else may be called.
@_cdecl("ot_dictation_init")
public func otDictationInit(_ callback: DictationReport, _ modelCallback: ModelReport) -> Bool {
    lock.withLock {
        if engine == nil { engine = makeDictationEngine() }
        report = callback
        modelReport = modelCallback
        return engine != nil
    }
}

@_cdecl("ot_dictation_check_model")
public func otDictationCheckModel(_ request: UInt64) {
    let (current, callback) = lock.withLock { (engine, modelReport) }
    guard let current, let callback else { return }
    current.checkModel(sink: ModelSink(request: request, report: callback))
}

@_cdecl("ot_dictation_install_model")
public func otDictationInstallModel(_ request: UInt64) {
    let (current, callback) = lock.withLock { (engine, modelReport) }
    guard let current, let callback else { return }
    current.installModel(sink: ModelSink(request: request, report: callback))
}

@_cdecl("ot_dictation_start")
public func otDictationStart(_ session: UInt64) {
    // Locals named apart from the globals: Swift before 6.4 cannot type-check the shadowed form.
    let (current, callback) = lock.withLock { (engine, report) }
    guard let current, let callback else { return }
    current.start(session: session, sink: DictationSink(session: session, report: callback))
}

@_cdecl("ot_dictation_stop")
public func otDictationStop(_ session: UInt64) {
    lock.withLock { engine }?.stop(session: session)
}

@_cdecl("ot_dictation_cancel")
public func otDictationCancel(_ session: UInt64) {
    lock.withLock { engine }?.cancel(session: session)
}
