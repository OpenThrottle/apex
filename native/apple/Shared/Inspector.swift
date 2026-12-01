// The inspector: a plan or task's fields in a column beside it (a sheet on a narrow window), kept out of
// the way of the description. The chat drawer's family (ChatDrawer.swift); `Intent.toggleInspector`
// shows and hides it, and app-core picks the default per width class.

import SwiftUI

/// The toolbar button that shows or hides the inspector.
struct InspectorToggle: View {
    let open: Bool
    let toggle: () -> Void

    var body: some View {
        Button(action: toggle) {
            Label(open ? "Hide details" : "Show details", systemImage: "sidebar.right")
        }
        .help(open ? "Hide details" : "Show details")
    }
}

extension View {
    /// Presents `content` as the inspector while `open`: a trailing column wide, a sheet titled
    /// "Details" on a compact width. The binding sends a toggle only when the value actually
    /// differs (a presentation binding also sets its current value back).
    func detailInspector<Content: View>(
        open: Bool, send: @escaping (Intent) -> Void, @ViewBuilder content: @escaping () -> Content
    ) -> some View {
        self
            .inspector(isPresented: Binding(get: { open }, set: { if $0 != open { send(.toggleInspector) } })) {
                InspectorSheet(send: send, content: content)
                    .inspectorColumnWidth(min: 280, ideal: 340, max: 460)
            }
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    InspectorToggle(open: open) { send(.toggleInspector) }
                }
            }
    }
}

/// The inspector's scrolling body; on a sheet it gets a "Details" title and a Done button.
private struct InspectorSheet<Content: View>: View {
    let send: (Intent) -> Void
    @ViewBuilder let content: () -> Content

    var body: some View {
        #if os(iOS)
        NavigationStack {
            sheetBody
                .navigationTitle("Details")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { send(.toggleInspector) }
                    }
                }
        }
        .presentationDetents([.medium, .large])
        #else
        sheetBody
        #endif
    }

    private var sheetBody: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) { content() }
                .otPadding(.lg)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(Tokens.Colors.surface)
    }
}
