// The toast region (OT plan f0d67eeb): transient notices stacked over every screen, drawn from
// `AppView.toasts` exactly as the Dioxus app draws them (crates/ui/src/toasts.rs). app-core owns the
// queue, the timers and the copy (an error toast already carries its Copy action); this draws a toast
// and sends back `toastAction`, `dismissToast` and `setToastHovered`.
//
// Placement: bottom-trailing on the Mac and iPad, the bottom edge on a compact iPhone, newest nearest
// the edge. The region clears whatever the screen reports with `reportsToastInset` (the chat dock and
// the chat composer), so it never covers the field a person types in. On iPhone it is attached inside
// the tab content, so the tab bar is already outside it.

import SwiftUI

// MARK: - Insets

/// The frames of the bottom-docked controls (the chat dock's composer, the chat composer) the region
/// must clear, by owner, in window coordinates. The region clears the highest one that sits under its
/// own column; a control beside the column (the dock under an inspector-wide region) is ignored.
@MainActor
final class ToastInsets: ObservableObject {
    @Published private(set) var frames: [String: CGRect] = [:]

    func set(_ id: String, frame: CGRect?) {
        guard frames[id] != frame else { return }
        frames[id] = frame
    }

    /// The smallest top among the controls reaching right of `minX`, or nil with none.
    func highest(rightOf minX: CGFloat) -> CGFloat? {
        frames.values.filter { $0.maxX > minX }.map(\.minY).min()
    }
}

extension EnvironmentValues {
    @Entry var toastInsets: ToastInsets?
}

private struct ToastInsetReporter: ViewModifier {
    let id: String
    @Environment(\.toastInsets) private var insets

    func body(content: Content) -> some View {
        content
            .background(
                GeometryReader { proxy in
                    Color.clear.onChange(of: proxy.frame(in: .global), initial: true) { _, frame in
                        insets?.set(id, frame: frame)
                    }
                }
            )
            .onDisappear { insets?.set(id, frame: nil) }
    }
}

/// `reportsToastInset` only while `enabled` (the dock's composer in the column, not in a sheet).
struct ToastInsetIf: ViewModifier {
    let id: String
    let enabled: Bool

    func body(content: Content) -> some View {
        if enabled { content.reportsToastInset(id) } else { content }
    }
}

extension View {
    /// Marks this view as docked at the bottom edge: the toast region stays above it.
    func reportsToastInset(_ id: String) -> some View {
        modifier(ToastInsetReporter(id: id))
    }

    /// Draws the toast region over this view.
    func toastOverlay(toasts: [ToastView], overflow: UInt32, send: @escaping (Intent) -> Void) -> some View {
        modifier(ToastOverlayModifier(toasts: toasts, overflow: overflow, send: send))
    }
}

private struct ToastOverlayModifier: ViewModifier {
    let toasts: [ToastView]
    let overflow: UInt32
    let send: (Intent) -> Void
    @StateObject private var insets = ToastInsets()

    func body(content: Content) -> some View {
        content
            .environment(\.toastInsets, insets)
            .overlay {
                ToastLayer(toasts: toasts, overflow: overflow, send: send, insets: insets).equatable()
            }
    }
}

// MARK: - Region

/// The cards and the "+N more" pill. Equatable so a push that changes nothing here (a streaming
/// reply pushes many times a second) does not redraw it.
private struct ToastLayer: View, Equatable {
    let toasts: [ToastView]
    let overflow: UInt32
    let send: (Intent) -> Void
    let insets: ToastInsets

    @ObservedObject private var observed: ToastInsets
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var announced: Set<UInt64> = []
    private let scale = OTScale()
    #if os(iOS)
    @Environment(\.horizontalSizeClass) private var sizeClass
    private var compact: Bool { sizeClass == .compact }
    #else
    private var compact: Bool { false }
    #endif

    init(toasts: [ToastView], overflow: UInt32, send: @escaping (Intent) -> Void, insets: ToastInsets) {
        self.toasts = toasts
        self.overflow = overflow
        self.send = send
        self.insets = insets
        _observed = ObservedObject(wrappedValue: insets)
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.toasts == rhs.toasts && lhs.overflow == rhs.overflow
    }

    var body: some View {
        GeometryReader { proxy in
            let region = proxy.frame(in: .global)
            // The cards' own column: the trailing toast width on a wide window, the full width on a phone.
            let columnMinX = compact ? region.minX : region.maxX - scale(Tokens.Layout.toastWidth) - scale(.md)
            let bottom = observed.highest(rightOf: columnMinX).map { max(0, region.maxY - $0) } ?? 0
            let ids = toasts.map(\.id)
            VStack(alignment: compact ? .center : .trailing, spacing: scale(.sm)) {
                if overflow > 0 {
                    Text("+\(overflow) more")
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .otPadding(.vertical, .xxs)
                        .otPadding(.horizontal, .sm)
                        .background(Tokens.Colors.surfaceRaised, in: Capsule())
                        .overlay(Capsule().stroke(Tokens.Colors.border, lineWidth: 1))
                        .accessibilityLabel("\(overflow) more notifications")
                }
                // Newest first in the view, so it is last here, on the bottom edge.
                ForEach(toasts.reversed(), id: \.id) { toast in
                    ToastCard(toast: toast, send: send)
                        .frame(maxWidth: scale(Tokens.Layout.toastWidth))
                        .transition(reduceMotion
                            ? .opacity
                            : .move(edge: .trailing).combined(with: .opacity))
                }
            }
            .animation(reduceMotion ? .easeOut(duration: 0.15) : .easeOut(duration: 0.2), value: ids)
            .frame(
                maxWidth: .infinity, maxHeight: .infinity,
                alignment: compact ? .bottom : .bottomTrailing
            )
            .otPadding(.horizontal, .md)
            .otPadding(.bottom, .md)
            .offset(y: -bottom)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("Notifications")
            .onChange(of: ids, initial: true) { _, ids in announce(ids) }
        }
    }

    /// Posts each toast's words once, when its id first appears. It moves no focus.
    private func announce(_ ids: [UInt64]) {
        let fresh = toasts.filter { !announced.contains($0.id) }
        announced.formIntersection(ids)
        announced.formUnion(ids)
        // Oldest first, so they are read in the order they arrived.
        for toast in fresh.reversed() {
            let words = [toast.title, toast.body].compactMap { $0 }.joined(separator: ". ")
            AccessibilityNotification.Announcement(words).post()
        }
    }
}

// MARK: - Card

private struct ToastCard: View {
    let toast: ToastView
    let send: (Intent) -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AccessibilityFocusState private var focus: Part?
    @State private var dragX: CGFloat = 0
    private let scale = OTScale()

    private enum Part: Hashable {
        case card, action(UInt8), close
    }

    private var tone: Color {
        switch toast.tone {
        case .info: Tokens.Colors.toneActive
        case .success: Tokens.Colors.toneSuccess
        case .warning: Tokens.Colors.toneWarning
        case .error: Tokens.Colors.toneDanger
        }
    }

    private var icon: String {
        switch toast.tone {
        case .info: "info.circle"
        case .success: "checkmark.circle"
        case .warning: "exclamationmark.triangle"
        case .error: "xmark.circle"
        }
    }

    private var toneWord: String {
        switch toast.tone {
        case .info: "Notice"
        case .success: "Success"
        case .warning: "Warning"
        case .error: "Error"
        }
    }

    var body: some View {
        OTHStack(alignment: .top, spacing: .sm) {
            Image(systemName: icon)
                .otFont(.body)
                .foregroundStyle(tone)
                .accessibilityHidden(true)
            OTVStack(alignment: .leading, spacing: .xxs) {
                Text(toast.title)
                    .otFont(.body, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.text)
                    .fixedSize(horizontal: false, vertical: true)
                if let body = toast.body {
                    Text(body)
                        .otFont(.caption)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .lineLimit(4)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !toast.actions.isEmpty {
                    OTHStack(spacing: .xs) {
                        ForEach(toast.actions.prefix(2), id: \.id) { action in
                            Button(action.label) {
                                send(.toastAction(toastId: toast.id, actionId: action.id))
                            }
                            .buttonStyle(ToastButtonStyle())
                            .accessibilityFocused($focus, equals: .action(action.id))
                        }
                    }
                    .otPadding(.top, .xs)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            if toast.dismissible {
                Button { send(.dismissToast(toastId: toast.id)) } label: {
                    Image(systemName: "xmark")
                        .otFont(.caption, weight: .semibold)
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Dismiss (Esc)")
                .accessibilityLabel("Dismiss")
                .accessibilityFocused($focus, equals: .close)
            }
        }
        .otPadding(.vertical, .sm)
        .otPadding(.leading, .md)
        .otPadding(.trailing, .sm)
        .background(Tokens.Colors.surfaceRaised)
        .overlay(alignment: .leading) {
            Rectangle().fill(tone).frame(width: Tokens.Layout.toastAccent)
        }
        .overlay(alignment: .bottomLeading) {
            if let remaining = toast.remainingMs, let total = toast.totalMs, total > 0 {
                ToastBar(
                    remainingMs: remaining, totalMs: total, generation: toast.timerGeneration,
                    paused: toast.hovered, tone: tone, animated: !reduceMotion)
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border, lineWidth: 1))
        .shadow(color: .black.opacity(Tokens.Opacity.shadow), radius: 8, y: 4)
        .offset(x: dragX)
        .opacity(1 - min(0.6, abs(dragX) / 300))
        .modifier(ToastDismissInput(toast: toast, send: send, dragX: $dragX))
        // The pointer over a card holds its timer; so does VoiceOver on any part of it.
        #if os(macOS)
        .onHover { send(.setToastHovered(toastId: toast.id, hovered: $0)) }
        #endif
        .accessibilityElement(children: .contain)
        .accessibilityLabel(toneWord)
        .accessibilityFocused($focus, equals: .card)
        .accessibilityAction(named: "Dismiss") {
            if toast.dismissible { send(.dismissToast(toastId: toast.id)) }
        }
        .onChange(of: focus != nil) { _, held in
            send(.setToastHovered(toastId: toast.id, hovered: held))
        }
    }
}

/// Esc on a focused card dismisses it, and a swipe on iOS does too.
private struct ToastDismissInput: ViewModifier {
    let toast: ToastView
    let send: (Intent) -> Void
    @Binding var dragX: CGFloat

    func body(content: Content) -> some View {
        let dismiss = { send(.dismissToast(toastId: toast.id)) }
        content
            .onKeyPress(.escape) {
                guard toast.dismissible else { return .ignored }
                dismiss()
                return .handled
            }
            #if os(macOS)
            .onExitCommand { if toast.dismissible { dismiss() } }
            #else
            .simultaneousGesture(
                DragGesture(minimumDistance: 12)
                    .onChanged { drag in
                        guard toast.dismissible, abs(drag.translation.width) > abs(drag.translation.height)
                        else { return }
                        dragX = drag.translation.width
                    }
                    .onEnded { drag in
                        let thrown = drag.predictedEndTranslation.width
                        if toast.dismissible, abs(drag.translation.width) > 60 || abs(thrown) > 160 {
                            withAnimation(.easeOut(duration: 0.15)) { dragX = thrown > 0 ? 400 : -400 }
                            dismiss()
                        } else {
                            withAnimation(.easeOut(duration: 0.15)) { dragX = 0 }
                        }
                    }
            )
            #endif
    }
}

private struct ToastButtonStyle: ButtonStyle {
    private let scale = OTScale()

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .otFont(.caption, weight: .semibold)
            .foregroundStyle(Tokens.Colors.text)
            .otPadding(.vertical, .xxs)
            .otPadding(.horizontal, .sm)
            .background(
                configuration.isPressed ? Tokens.Colors.border : Tokens.Colors.surface,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm).stroke(Tokens.Colors.border, lineWidth: 1))
    }
}

/// The 2pt countdown along the foot of a card: it runs from `remainingMs / totalMs` to nothing over
/// `remainingMs` (as of the timer's start), and holds still while `paused`. A new `generation`
/// restarts it from there; nothing else does, so a push that changes nothing leaves it running.
private struct ToastBar: View {
    let remainingMs: UInt64
    let totalMs: UInt64
    let generation: UInt64
    let paused: Bool
    let tone: Color
    let animated: Bool

    @State private var fraction: CGFloat

    init(
        remainingMs: UInt64, totalMs: UInt64, generation: UInt64, paused: Bool, tone: Color,
        animated: Bool
    ) {
        self.remainingMs = remainingMs
        self.totalMs = totalMs
        self.generation = generation
        self.paused = paused
        self.tone = tone
        self.animated = animated
        _fraction = State(initialValue: CGFloat(remainingMs) / CGFloat(totalMs))
    }

    private struct Run: Equatable {
        let generation: UInt64
        let paused: Bool
    }

    var body: some View {
        GeometryReader { proxy in
            Rectangle()
                .fill(tone.opacity(Tokens.Opacity.outline))
                .frame(width: proxy.size.width * fraction, height: Tokens.Layout.toastBar)
                .frame(maxHeight: .infinity, alignment: .bottom)
        }
        .accessibilityHidden(true)
        .allowsHitTesting(false)
        .task(id: Run(generation: generation, paused: paused)) {
            let start = CGFloat(remainingMs) / CGFloat(totalMs)
            // Snap to where the countdown stands, then run it down.
            withTransaction(Transaction(animation: nil)) { fraction = start }
            guard animated, !paused, remainingMs > 0 else { return }
            withAnimation(.linear(duration: Double(remainingMs) / 1000)) { fraction = 0 }
        }
    }
}
