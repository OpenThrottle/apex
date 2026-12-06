// The N of M stepper: a previous button, "3 of 9" and a next button. `ToolbarStepper` draws
// app-core's `ToolbarStepperView` (its label and both actions, with their disabled reasons) for the
// route toolbar; `SiblingStepper` draws a `StepperView` for a screen that carries its own.

import SwiftUI

extension ToolbarActionView {
    /// An action is live unless app-core gave a reason it is not.
    var isEnabled: Bool { disabledReason == nil }
}

struct ToolbarStepper: View {
    let stepper: ToolbarStepperView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .xs) {
            step(stepper.prev, icon: "chevron.up")
            Text(stepper.label)
                .otFont(.caption, weight: .medium)
                .foregroundStyle(Tokens.Colors.textMuted)
                .monospacedDigit()
                .otPadding(.horizontal, .md)
            step(stepper.next, icon: "chevron.down")
        }
        .accessibilityElement(children: .contain)
    }

    private func step(_ action: ToolbarActionView, icon: String) -> some View {
        Button { send(action.intent) } label: {
            Image(systemName: icon).otPadding(.horizontal, .md)
        }
        .buttonStyle(.borderless)
        .disabled(!action.isEnabled)
        .help(action.disabledReason ?? action.label)
        .accessibilityLabel(action.label)
        .accessibilityHint(action.disabledReason ?? "")
    }
}

/// A `StepperView` (position, total, the neighbours' ids and the shortcut keys) over the caller's
/// own step actions, which take the neighbour's id.
struct SiblingStepper: View {
    let stepper: StepperView
    let label: String
    let step: (String) -> Void

    var body: some View {
        OTHStack(spacing: .xs) {
            button(id: stepper.prevId, icon: "chevron.up", key: stepper.prevKey, name: "Previous")
            Text("\(stepper.position) of \(stepper.total)")
                .otFont(.caption, weight: .medium)
                .foregroundStyle(Tokens.Colors.textMuted)
                .monospacedDigit()
            button(id: stepper.nextId, icon: "chevron.down", key: stepper.nextKey, name: "Next")
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(label)
    }

    private func button(id: String?, icon: String, key: String, name: String) -> some View {
        Button { if let id { step(id) } } label: { Image(systemName: icon) }
            .buttonStyle(.borderless)
            .disabled(id == nil)
            .help("\(name) (\(key))")
            .accessibilityLabel("\(name) (\(key))")
    }
}
