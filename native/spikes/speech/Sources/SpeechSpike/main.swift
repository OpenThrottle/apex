// Usage: swift run -c release SpeechSpike [--engine analyzer|sf] [--context] [voice ...]
// Reads ../../utterances.tsv and audio/<voice>/<id>.wav (render.sh), prints one TSV row per clip
// (engine, voice, id, wer, first-partial ms, final ms, hypothesis) and a per-voice summary.
import AVFoundation
import Foundation
import Speech

let vocabulary = [
    "otd", "OpenThrottle", "app-core", "apex", "sqlx", "clippy", "cargo xtask", "UniFFI", "Dioxus",
    "commander", "dogfood", "steer", "cutover", "SQLite",
]

struct Clip { let id: String; let text: String }
struct Result { let hyp: String; let firstPartialMs: Double?; let finalMs: Double }

func loadClips() throws -> [Clip] {
    try String(contentsOfFile: "utterances.tsv", encoding: .utf8)
        .split(separator: "\n").compactMap { line in
            let p = line.split(separator: "\t", maxSplits: 1)
            return p.count == 2 ? Clip(id: String(p[0]), text: String(p[1])) : nil
        }
}

func words(_ s: String) -> [String] {
    s.lowercased()
        .replacingOccurrences(of: "-", with: " ")
        .components(separatedBy: CharacterSet.alphanumerics.inverted)
        .filter { !$0.isEmpty }
}

func wer(ref: String, hyp: String) -> (errors: Int, count: Int) {
    let r = words(ref), h = words(hyp)
    var d = Array(0...h.count)
    for i in 1...max(r.count, 1) where !r.isEmpty {
        var prev = d[0]; d[0] = i
        for j in stride(from: 1, through: h.count, by: 1) {
            let cur = d[j]
            d[j] = min(d[j] + 1, d[j - 1] + 1, prev + (r[i - 1] == h[j - 1] ? 0 : 1))
            prev = cur
        }
    }
    return (d[h.count], r.count)
}

func ms(since t0: ContinuousClock.Instant) -> Double {
    let d = ContinuousClock.now - t0
    return Double(d.components.seconds) * 1000 + Double(d.components.attoseconds) / 1e15
}

// MARK: SpeechAnalyzer + SpeechTranscriber (macOS 26)

func ensureAssets(_ t: SpeechTranscriber) async throws {
    let t0 = ContinuousClock.now
    if let req = try await AssetInventory.assetInstallationRequest(supporting: [t]) {
        FileHandle.standardError.write("downloading speech assets…\n".data(using: .utf8)!)
        try await req.downloadAndInstall()
        FileHandle.standardError.write("assets installed in \(Int(ms(since: t0))) ms\n".data(using: .utf8)!)
    } else {
        FileHandle.standardError.write("assets already installed\n".data(using: .utf8)!)
    }
}

func analyze(_ url: URL, context: Bool) async throws -> Result {
    let transcriber = SpeechTranscriber(
        locale: Locale(identifier: "en-US"), transcriptionOptions: [],
        reportingOptions: [.volatileResults], attributeOptions: [])
    let analyzer = SpeechAnalyzer(modules: [transcriber])
    if context {
        let ctx = AnalysisContext()
        ctx.contextualStrings[.general] = vocabulary
        try await analyzer.setContext(ctx)
    }
    let file = try AVAudioFile(forReading: url)
    let t0 = ContinuousClock.now
    let collector = Task { () -> (String, Double?) in
        var final = "", first: Double? = nil
        for try await r in transcriber.results {
            if first == nil { first = ms(since: t0) }
            if r.isFinal { final += String(r.text.characters) }
        }
        return (final, first)
    }
    if let last = try await analyzer.analyzeSequence(from: file) {
        try await analyzer.finalizeAndFinish(through: last)
    } else {
        await analyzer.cancelAndFinishNow()
    }
    let (hyp, first) = try await collector.value
    return Result(hyp: hyp, firstPartialMs: first, finalMs: ms(since: t0))
}

// MARK: SFSpeechRecognizer, on-device only (the fallback for macOS 14 / iOS 17)

func recognize(_ url: URL, context: Bool) async throws -> Result {
    guard let rec = SFSpeechRecognizer(locale: Locale(identifier: "en-US")), rec.supportsOnDeviceRecognition else {
        throw NSError(domain: "spike", code: 1, userInfo: [NSLocalizedDescriptionKey: "no on-device SFSpeechRecognizer"])
    }
    let req = SFSpeechURLRecognitionRequest(url: url)
    req.requiresOnDeviceRecognition = true
    req.shouldReportPartialResults = true
    req.addsPunctuation = false
    if context { req.contextualStrings = vocabulary }
    let t0 = ContinuousClock.now
    return try await withCheckedThrowingContinuation { cont in
        var first: Double? = nil, done = false
        _ = rec.recognitionTask(with: req) { result, error in
            if done { return }
            if let result {
                if first == nil { first = ms(since: t0) }
                if result.isFinal {
                    done = true
                    cont.resume(returning: Result(hyp: result.bestTranscription.formattedString, firstPartialMs: first, finalMs: ms(since: t0)))
                }
            } else if let error {
                done = true
                cont.resume(throwing: error)
            }
        }
    }
}

// MARK: main

// Run as an .app (needed for the SFSpeechRecognizer TCC prompt), cwd is /; SPIKE_DIR points back here.
if let dir = ProcessInfo.processInfo.environment["SPIKE_DIR"] { FileManager.default.changeCurrentDirectoryPath(dir) }

var args = Array(CommandLine.arguments.dropFirst())
var engine = "analyzer", context = false
if let i = args.firstIndex(of: "--engine") { engine = args[i + 1]; args.removeSubrange(i...(i + 1)) }
if let i = args.firstIndex(of: "--context") { context = true; args.remove(at: i) }
let voices = args.isEmpty ? ["Samantha", "Reed", "Daniel", "Karen", "Rishi"] : args

let clips = try loadClips()
if engine == "analyzer" {
    FileHandle.standardError.write("SpeechTranscriber.isAvailable=\(SpeechTranscriber.isAvailable)\n".data(using: .utf8)!)
    let installed = await SpeechTranscriber.installedLocales.map(\.identifier)
    FileHandle.standardError.write("installed locales: \(installed)\n".data(using: .utf8)!)
    try await ensureAssets(SpeechTranscriber(locale: Locale(identifier: "en-US"), preset: .transcription))
} else {
    let status = await withCheckedContinuation { c in SFSpeechRecognizer.requestAuthorization { c.resume(returning: $0) } }
    FileHandle.standardError.write("SFSpeechRecognizer authorization: \(status.rawValue)\n".data(using: .utf8)!)
}

print("engine\tcontext\tvoice\tid\twer\tfirst_ms\tfinal_ms\thyp")
var summary: [(String, Int, Int, [Double], [Double])] = []
for v in voices {
    var errs = 0, total = 0, firsts: [Double] = [], finals: [Double] = []
    for c in clips {
        let url = URL(fileURLWithPath: "audio/\(v)/\(c.id).wav")
        do {
            let r = engine == "analyzer" ? try await analyze(url, context: context) : try await recognize(url, context: context)
            let w = wer(ref: c.text, hyp: r.hyp)
            errs += w.errors; total += w.count
            if let f = r.firstPartialMs { firsts.append(f) }
            finals.append(r.finalMs)
            print("\(engine)\(context ? "+ctx" : "")\t\(context)\t\(v)\t\(c.id)\t\(String(format: "%.2f", Double(w.errors) / Double(w.count)))\t\(Int(r.firstPartialMs ?? -1))\t\(Int(r.finalMs))\t\(r.hyp)")
        } catch {
            let w = words(c.text).count
            errs += w; total += w
            print("\(engine)\t\(context)\t\(v)\t\(c.id)\t1.00\t-1\t-1\tERROR: \(error.localizedDescription)")
        }
    }
    summary.append((v, errs, total, firsts, finals))
}
func median(_ xs: [Double]) -> Int { xs.isEmpty ? -1 : Int(xs.sorted()[xs.count / 2]) }
var allE = 0, allT = 0
for (v, e, t, f, fin) in summary {
    allE += e; allT += t
    FileHandle.standardError.write(String(format: "%@ %@%@ WER %.1f%%  median first-partial %d ms  median final %d ms\n",
        engine, context ? "+ctx " : "", v.padding(toLength: 9, withPad: " ", startingAt: 0), 100 * Double(e) / Double(t), median(f), median(fin)).data(using: .utf8)!)
}
FileHandle.standardError.write(String(format: "%@ %@ALL WER %.1f%%\n", engine, context ? "+ctx " : "", 100 * Double(allE) / Double(allT)).data(using: .utf8)!)
