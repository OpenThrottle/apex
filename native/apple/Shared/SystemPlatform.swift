// What app-core's toasts ask of the system: copy text, open a link. app-core decides what and
// whether (it only asks for a safe link) and calls these on any thread; this file only delivers.

import Foundation
#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

final class SystemPlatform: Platform, @unchecked Sendable {
    func copyText(text: String) {
        DispatchQueue.main.async {
            #if canImport(AppKit)
            let pasteboard = NSPasteboard.general
            pasteboard.clearContents()
            pasteboard.setString(text, forType: .string)
            #elseif canImport(UIKit)
            UIPasteboard.general.string = text
            #endif
        }
    }

    func openUrl(url: String) {
        guard let target = URL(string: url) else { return }
        DispatchQueue.main.async {
            #if canImport(AppKit)
            NSWorkspace.shared.open(target)
            #elseif canImport(UIKit)
            UIApplication.shared.open(target)
            #endif
        }
    }
}
