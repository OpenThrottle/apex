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
    /// "Details" on a compact width. The binding sets the value rather than toggling it: SwiftUI
    /// writes it back after the toolbar button's toggle, and a toggle from a stale `open` reopened
    /// the column.
    func detailInspector<Content: View>(
        open: Bool, send: @escaping (Intent) -> Void, @ViewBuilder content: @escaping () -> Content
    ) -> some View {
        self
            .inspector(isPresented: Binding(get: { open }, set: { send(.setInspectorOpen(open: $0)) })) {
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

extension View {
    /// The inspector for a screen that decides its own width: a trailing column while `wide`, a
    /// "Details"-style sheet (macOS too) while `open` otherwise. No toolbar toggle: the screen
    /// carries its own button for the sheet.
    func detailInspector<Content: View>(
        wide: Bool, open: Binding<Bool>, title: String, @ViewBuilder content: @escaping () -> Content
    ) -> some View {
        self
            .inspector(isPresented: .constant(wide)) {
                InspectorBody(content: content)
                    .inspectorColumnWidth(min: 260, ideal: 300, max: 360)
            }
            .sheet(isPresented: Binding(get: { open.wrappedValue && !wide }, set: { open.wrappedValue = $0 })) {
                NavigationStack {
                    InspectorBody(content: content)
                        .navigationTitle(title)
                        #if os(iOS)
                        .navigationBarTitleDisplayMode(.inline)
                        #endif
                        .toolbar {
                            ToolbarItem(placement: .confirmationAction) {
                                Button("Done") { open.wrappedValue = false }
                            }
                        }
                }
                #if os(macOS)
                .frame(minWidth: 360, minHeight: 420)
                #else
                .presentationDetents([.medium, .large])
                #endif
            }
    }
}

/// The inspector's scrolling body, with no sheet chrome.
private struct InspectorBody<Content: View>: View {
    @ViewBuilder let content: () -> Content

    var body: some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) { content() }
                .otPadding(.lg)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .background(Tokens.Colors.surface)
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
                        Button("Done") { send(.setInspectorOpen(open: false)) }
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
