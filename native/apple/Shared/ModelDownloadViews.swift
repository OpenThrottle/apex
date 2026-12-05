// The embedding model's download, drawn from app-core's `ModelDownloadView`: a Settings row, and
// the compact form under the keyword-only notices of the ⌘K palette and the Search screen. Every
// label, flag and number comes from app-core (`model_fetch`); nothing is derived here.

import SwiftUI

/// The Download, Cancel or Retry button the view allows, if any.
private struct ModelDownloadButtons: View {
    let view: ModelDownloadView
    let send: (Intent) -> Void

    var body: some View {
        OTHStack(spacing: .sm) {
            if view.canCancel {
                Button("Cancel") { send(.cancelModelDownload) }
            }
            if view.state == .missing || view.state == .failed {
                Button(view.downloadLabel) { send(.downloadModel) }
                    .disabled(!view.canDownload)
                    .help(view.canDownload ? "" : (view.downloadDisabledReason ?? ""))
            }
        }
    }
}

/// Settings › General › Search: the model's status, progress, its detail or error, and buttons.
struct ModelDownloadRows: View {
    let view: ModelDownloadView
    let send: (Intent) -> Void

    var body: some View {
        LabeledContent(view.title) {
            OTHStack(spacing: .sm) {
                if view.state == .downloading, view.percent == nil {
                    ProgressView().controlSize(.small)
                }
                Text(view.statusLabel).foregroundStyle(view.statusTone.color)
            }
        }
        if view.state == .downloading, let percent = view.percent {
            ProgressView(value: Double(percent), total: 100)
                .accessibilityLabel("Search model download")
        }
        if let detail = view.detail {
            Text(detail)
                .otFont(.caption)
                .foregroundStyle(view.state == .failed ? Tokens.Colors.toneDanger : Tokens.Colors.textMuted)
        }
        ModelDownloadButtons(view: view, send: send)
    }
}

/// Under a keyword-only notice: the download button, or its progress, or why it failed.
struct ModelDownloadNotice: View {
    let view: ModelDownloadView
    let send: (Intent) -> Void

    var body: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            if view.state == .downloading || view.state == .failed {
                OTHStack(spacing: .sm) {
                    if view.state == .downloading, view.percent == nil {
                        ProgressView().controlSize(.small)
                    }
                    Text(view.statusLabel)
                        .foregroundStyle(view.state == .failed ? Tokens.Colors.toneDanger : Tokens.Colors.text)
                    if let detail = view.detail {
                        Text(detail).foregroundStyle(view.state == .failed ? Tokens.Colors.toneDanger : Tokens.Colors.textMuted)
                    }
                }
            }
            if view.state == .downloading, let percent = view.percent {
                ProgressView(value: Double(percent), total: 100)
                    .accessibilityLabel("Search model download")
            }
            ModelDownloadButtons(view: view, send: send)
                .controlSize(.small)
        }
        .otFont(.caption)
    }
}
