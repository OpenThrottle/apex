// Local notifications for scheduled runs, on macOS and iOS. app-core decides whether to notify and
// what to say (crates/app-core/src/notifications.rs) and calls `notify`; this file only delivers
// through UNUserNotificationCenter and reports a tap, which AppModel turns into the existing
// `selectChat` intent. Permission is asked lazily: when the user turns notifications on in
// Settings (`prepare`), or when the first notification would be posted, never at launch.

import Foundation
import UserNotifications
#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

final class ScheduleNotifier: NSObject, Notifier, UNUserNotificationCenterDelegate, @unchecked Sendable {
    private static let chatKey = "chatId"

    /// Called on the main actor with the chat to open when a notification is tapped.
    @MainActor var onOpenChat: ((String) -> Void)?

    private var center: UNUserNotificationCenter { UNUserNotificationCenter.current() }

    override init() {
        super.init()
        center.delegate = self
    }

    // MARK: Notifier (called by app-core, on any thread)

    func notify(notification: RunNotification) {
        Task {
            guard await authorized(askIfUndecided: true) else { return }
            let content = UNMutableNotificationContent()
            content.title = notification.title
            content.body = notification.body
            content.sound = .default
            content.threadIdentifier = "scheduled-runs"
            if let chatId = notification.chatId {
                content.userInfo = [Self.chatKey: chatId]
            }
            // The run's id names the request, so a second post replaces the first.
            let request = UNNotificationRequest(identifier: notification.id, content: content, trigger: nil)
            do {
                try await center.add(request)
            } catch {
                NSLog("ScheduleNotifier: could not post a notification: \(error.localizedDescription)")
            }
        }
    }

    func prepare() {
        Task { _ = await authorized(askIfUndecided: true) }
    }

    /// Whether notifications may be shown, asking once when the user has not been asked.
    private func authorized(askIfUndecided: Bool) async -> Bool {
        let settings = await center.notificationSettings()
        switch settings.authorizationStatus {
        case .authorized, .provisional:
            return true
        case .notDetermined:
            guard askIfUndecided else { return false }
            return (try? await center.requestAuthorization(options: [.alert, .sound])) ?? false
        default:
            return false
        }
    }

    // MARK: UNUserNotificationCenterDelegate

    /// While the app is frontmost app-core shows the same news as an in-app toast (it raises one
    /// with every notification), so the system banner is suppressed rather than doubled. In the
    /// background (or on another Space) a macOS app still receives this call, so check the state:
    /// then the banner shows as before.
    func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        let active = await MainActor.run { Self.appIsActive }
        return active ? [] : [.banner, .list, .sound]
    }

    @MainActor private static var appIsActive: Bool {
        #if canImport(AppKit)
        NSApplication.shared.isActive
        #else
        UIApplication.shared.applicationState == .active
        #endif
    }

    func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse
    ) async {
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier,
              let chatId = response.notification.request.content.userInfo[Self.chatKey] as? String
        else { return }
        await MainActor.run { onOpenChat?(chatId) }
    }
}
