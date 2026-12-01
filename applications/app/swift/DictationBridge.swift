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

nonisolated(unsafe) private var engine: DictationEngine?
nonisolated(unsafe) private var report: DictationReport?
private let lock = NSLock()

/// Make the engine and remember where results go. False where there is no on-device engine
/// (below macOS 26), and then nothing else may be called.
@_cdecl("ot_dictation_init")
public func otDictationInit(_ callback: DictationReport) -> Bool {
    lock.withLock {
        if engine == nil { engine = makeDictationEngine() }
        report = callback
        return engine != nil
    }
}

@_cdecl("ot_dictation_start")
public func otDictationStart(_ session: UInt64) {
    let (engine, report) = lock.withLock { (engine, report) }
    guard let engine, let report else { return }
    engine.start(session: session, sink: DictationSink(session: session, report: report))
}

@_cdecl("ot_dictation_stop")
public func otDictationStop(_ session: UInt64) {
    lock.withLock { engine }?.stop(session: session)
}

@_cdecl("ot_dictation_cancel")
public func otDictationCancel(_ session: UInt64) {
    lock.withLock { engine }?.cancel(session: session)
}
