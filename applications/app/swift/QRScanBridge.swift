// The C face of the SwiftUI app's QR scanner, for the Dioxus app on iOS (which has no Swift side).
// `build.rs` compiles this file together with `native/apple/Shared/QRScanner.swift` into a static
// library. That file's `ScannerSheet` pads its Cancel button with the SwiftUI app's spacing tokens;
// the one token it names is declared here, like `DictationBridge.swift` declares UniFFI's names, so
// the frozen file serves both apps unchanged.

#if os(iOS)
import AVFoundation
import SwiftUI
import UIKit

/// What `ScannerSheet` expects from the SwiftUI app's `Spacing.swift`.
enum OTSpace {
    case lg

    /// `Tokens.Space.lg` (crates/design-tokens/tokens.toml).
    var points: CGFloat { 20 }
}

extension View {
    func otPadding(_ space: OTSpace) -> some View {
        padding(space.points)
    }
}

/// Rust's callback `(request, text)`: the code read, or null when the user cancelled or there was
/// nothing to present the scanner over.
public typealias ScanReport = @convention(c) (UInt64, UnsafePointer<CChar>?) -> Void

/// Whether this device has a camera to scan with (the simulator has none).
@_cdecl("ot_qr_scan_available")
public func otQrScanAvailable() -> Bool {
    AVCaptureDevice.default(for: .video) != nil
}

/// Present the scanner full screen over the app and report once: the first code, or null.
@_cdecl("ot_qr_scan")
public func otQrScan(request: UInt64, report: ScanReport) {
    DispatchQueue.main.async {
        guard let presenter = topController() else { return report(request, nil) }
        weak var host: UIViewController?
        var reported = false
        let sheet = ScannerSheet { code in
            guard !reported else { return }
            reported = true
            host?.dismiss(animated: true)
            if let code {
                code.withCString { report(request, $0) }
            } else {
                report(request, nil)
            }
        }
        let controller = UIHostingController(rootView: sheet)
        controller.modalPresentationStyle = .fullScreen
        host = controller
        presenter.present(controller, animated: true)
    }
}

/// The view controller on top of the key window: the one to present over.
private func topController() -> UIViewController? {
    let window = UIApplication.shared.connectedScenes
        .compactMap { $0 as? UIWindowScene }
        .flatMap(\.windows)
        .first(where: \.isKeyWindow)
    var top = window?.rootViewController
    while let presented = top?.presentedViewController {
        top = presented
    }
    return top
}
#endif
