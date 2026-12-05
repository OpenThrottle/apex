// The banner over a screen (OT plan 1859ca43). app-core decides the words,
// the tone, the spinner and the buttons (`ConnectionView.banner`): a daemon that is starting gets a
// quiet line with a spinner, one that is down a warning with a way out. This draws them, the same
// over every screen, and does what the buttons say.

import SwiftUI

struct ConnectionBannerView: View {
    /// The screen under it failed its last refresh (app-core's words); loading is never this.
    let problem: ScreenProblem?
    let connection: ConnectionView
    let send: (Intent) -> Void
    #if os(macOS)
    @Environment(\.daemonService) private var daemon
    #endif

    var body: some View {
        if let banner = connection.banner {
            row(banner)
        } else if let problem {
            problemRow(problem)
        }
    }

    private func problemRow(_ problem: ScreenProblem) -> some View {
        let shape = RoundedRectangle(cornerRadius: Tokens.Radius.sm)
        return OTHStack(spacing: .sm) {
            Text(problem.text)
                .otFont(.body)
                .foregroundStyle(.white)
            OTSpacer(minLength: .sm)
            if problem.canRetry {
                Button("Retry") { send(.refresh) }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .tint(.white)
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(problem.tone.color, in: shape)
    }

    private func row(_ banner: ConnectionBanner) -> some View {
        // Starting is news, not a problem: no warning colour until there is something to do.
        let quiet = banner.tone != .warning && banner.tone != .danger
        let shape = RoundedRectangle(cornerRadius: Tokens.Radius.sm)
        return OTHStack(spacing: .sm) {
            if banner.busy {
                ProgressView()
                    .controlSize(.small)
                    // A light spinner on the warning colour.
                    .environment(\.colorScheme, quiet ? colorScheme : .dark)
                    .accessibilityHidden(true)
            }
            Text(banner.text)
                .otFont(.body)
                .foregroundStyle(quiet ? Tokens.Colors.text : .white)
            OTSpacer(minLength: .sm)
            ForEach(banner.actions, id: \.self) { action in
                Button(Self.label(action)) { perform(action) }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .tint(quiet ? nil : .white)
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.horizontal, .md)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(quiet ? Tokens.Colors.surfaceRaised : banner.tone.color, in: shape)
        .overlay { if quiet { shape.stroke(Tokens.Colors.border) } }
    }

    @Environment(\.colorScheme) private var colorScheme

    static func label(_ action: ConnectionAction) -> String {
        switch action {
        case .tryAgain: "Try Again"
        case .openLoginItems: "Open Login Items…"
        case .copyDiagnostics: "Copy Diagnostics"
        }
    }

    private func perform(_ action: ConnectionAction) {
        switch action {
        case .tryAgain:
            #if os(macOS)
            // The Mac app owns the daemon: asking again means nudging launchd again.
            daemon?.tryAgain()
            #endif
            send(.retryConnection)
        case .openLoginItems:
            #if os(macOS)
            daemon?.openLoginItems()
            #endif
        case .copyDiagnostics:
            copyDiagnostics()
        }
    }

    private func copyDiagnostics() {
        let label = "Diagnostics"
        #if os(macOS)
        let host = daemon?.diagnostics
        let core = connection.diagnostics
        let send = send
        Task {
            var parts = [core]
            if let host { parts.append(host) }
            // What `ot doctor` finds, when the app carries `ot` (a packaged build).
            if BundledOt.exists {
                let doctor = await BundledOt.run(["doctor"])
                let text = (String(data: doctor.stdout, encoding: .utf8) ?? "") + doctor.stderr
                parts.append("ot doctor:\n" + text.trimmingCharacters(in: .whitespacesAndNewlines))
            }
            send(.copyText(text: parts.joined(separator: "\n\n"), label: label))
        }
        #else
        send(.copyText(text: connection.diagnostics, label: label))
        #endif
    }
}
