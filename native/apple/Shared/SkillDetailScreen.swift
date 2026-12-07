// A skill's screen (boards 4c and 4d): the repository's skills in a rail, the open file in the main
// column (`SKILL.md` as a frontmatter card and rendered Markdown, any other file as numbered source)
// and the skill's choice, properties and files beside it. Everything shown comes from
// `RepositorySkillDetailView`; the title bar (breadcrumb, stepper, Copy path, Reveal in Finder, Open
// in editor) is `view.toolbar`, drawn by the shell. The Dioxus app draws the same view
// (`crates/ui/src/skill_detail.rs`).
//
// A phone has no rail (the stepper in the title bar goes to the previous and next skill), puts the
// choice, properties and files under the body, shows the choice read-only, and leaves out what acts
// on the Mac's disk (Reveal in Finder, Open in editor) and the keys.

import SwiftUI

/// The file a skill is read from: what "Back to SKILL.md" selects.
private let skillFile = "SKILL.md"

struct SkillDetailScreen: View {
    let view: RepositorySkillDetailView
    let send: (Intent) -> Void

    @State private var railOpen = false
    private let scale = OTScale()

    private func input(_ input: RepositorySkillsInput) { send(.repositorySkills(input: input)) }

    var body: some View {
        OTVStack(spacing: .xs) {
            screen
            #if os(macOS)
            KeyStrip(hints: view.keyHints.map { ($0.key ?? "", $0.label) })
            #endif
        }
    }

    private var screen: some View {
        GeometryReader { geometry in
            #if os(macOS)
            let wide = geometry.size.width >= scale(760)
            #else
            let wide = false
            #endif
            let railWidth = min(max(geometry.size.width * 0.22, scale(200)), scale(280))
            Group {
                #if os(macOS)
                if wide {
                    HStack(spacing: 0) {
                        rail.frame(width: railWidth)
                        Divider()
                        column(wide: true)
                    }
                } else {
                    column(wide: false)
                        .sheet(isPresented: $railOpen) { railSheet }
                }
                #else
                column(wide: false)
                #endif
            }
            .detailInspector(wide: wide, open: .constant(false), title: view.choice.heading) {
                inspector
            }
        }
        .background(Tokens.Colors.surface)
        #if os(macOS)
        .background { shortcuts }
        #endif
        // Another skill (stepped to, or picked in the rail) closes the sheet.
        .onChange(of: view.path) { _, _ in railOpen = false }
    }

    // MARK: Keys

    #if os(macOS)
    /// J and K step to the next and previous skill, H hides or shows this one here, O opens the file
    /// in the editor and Esc goes back to the list: the keys the Dioxus screen listens for.
    private var shortcuts: some View {
        ZStack {
            Button("Previous skill") { input(.step(direction: .previous)) }
                .keyboardShortcut("k", modifiers: [])
            Button("Next skill") { input(.step(direction: .next)) }
                .keyboardShortcut("j", modifiers: [])
            Button("Hide or show here") {
                if view.choice.canChange {
                    send(skillChoiceIntent(
                        name: view.name, repositoryId: view.repositoryId, hidden: view.loaded
                    ))
                }
            }
            .keyboardShortcut("h", modifiers: [])
            Button("Open in editor") { input(.openInEditor) }.keyboardShortcut("o", modifiers: [])
            Button("Back to the list") { input(.backToList) }.keyboardShortcut(.escape, modifiers: [])
        }
        .opacity(0)
        .frame(width: 0, height: 0)
        .accessibilityHidden(true)
    }
    #endif

    // MARK: Rail

    #if os(macOS)
    private var rail: some View {
        ScrollViewReader { proxy in
            ScrollView {
                OTLazyVStack(alignment: .leading, spacing: .xxs) {
                    ForEach(view.rail, id: \.label) { group in
                        OTHStack(spacing: .sm) {
                            Text(group.label).otFont(.caption, weight: .semibold)
                                .accessibilityAddTraits(.isHeader)
                            OTSpacer(minLength: .sm)
                            Text(String(group.count)).otFont(.caption)
                        }
                        .foregroundStyle(Tokens.Colors.textMuted)
                        .otPadding(.horizontal, .sm)
                        .otPadding(.top, .sm)
                        ForEach(group.rows, id: \.key) { row in
                            SkillRailRow(row: row) { input(.open(path: row.key)) }
                        }
                    }
                }
                .otPadding(.sm)
            }
            .onChange(of: view.path) { _, _ in
                if let key = view.rail.lazy.flatMap(\.rows).first(where: \.current)?.key { proxy.scrollTo(key) }
            }
        }
        .background(Tokens.Colors.surface)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(view.railHeading)
    }

    private var railSheet: some View {
        NavigationStack {
            rail
                .navigationTitle(view.railHeading)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button(view.railHeading) { railOpen = false }
                    }
                }
        }
        .frame(minWidth: scale(360), minHeight: scale(420))
    }
    #endif

    // MARK: Main column

    private func column(wide: Bool) -> some View {
        ScrollView {
            OTVStack(alignment: .leading, spacing: .lg) {
                #if os(macOS)
                if !wide {
                    Button(view.railHeading) { railOpen = true }.buttonStyle(.bordered)
                }
                #endif
                header
                if let error = view.error { Banner(text: error, tone: .danger) }
                file
                if !wide { inspector }
            }
            .otPadding(.lg)
            .otMaxWidth(.reading, alignment: .leading)
            .frame(maxWidth: .infinity)
            .panToScroll()
        }
        .id(view.path)
    }

    /// The skill's name, whether a run here loads it, and where it comes from.
    private var header: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            OTHStack(spacing: .sm) {
                Text(view.name).otFont(.mono, weight: .semibold).foregroundStyle(Tokens.Colors.text)
                    .textSelection(.enabled)
                    .accessibilityAddTraits(.isHeader)
                SoftPill(text: view.stateLabel, tone: view.stateTone)
                if view.loading { ProgressView().controlSize(.small) }
            }
            OTVStack(alignment: .leading, spacing: .xxs) {
                Text(view.sourceLabel).otFont(.caption)
                Text(view.folderLabel).otFont(.mono).textSelection(.enabled)
                OTHStack(spacing: .md) {
                    Text(view.slashLabel).otFont(.caption)
                    if !view.filesLabel.isEmpty { Text(view.filesLabel).otFont(.caption) }
                }
            }
            .foregroundStyle(Tokens.Colors.textMuted)
        }
    }

    private var showFrontmatter: Bool {
        let content = view.content
        return !content.isOtherFile && content.kind == .markdown && content.rendered
            && !view.frontmatter.isEmpty
    }

    /// The open file: the header line, then what the file is.
    private var file: some View {
        let content = view.content
        return OTVStack(alignment: .leading, spacing: .md) {
            OTHStack(spacing: .md) {
                if !content.modes.isEmpty {
                    Picker(
                        content.path,
                        selection: Binding(
                            get: { content.modes.first(where: \.selected)?.rendered ?? content.rendered },
                            set: { input(.setRendered(rendered: $0)) }
                        )
                    ) {
                        ForEach(content.modes, id: \.label) { Text($0.label).tag($0.rendered) }
                    }
                    .labelsHidden()
                    .pickerStyle(.segmented)
                    .fixedSize()
                }
                Text(content.header).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    .textSelection(.enabled)
                if let back = content.backLabel {
                    Button(back) { input(.selectFile(path: skillFile)) }
                        .otLinkButton()
                        .otFont(.caption)
                }
            }
            if showFrontmatter { frontmatter }
            SkillBody(content: content, input: input)
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(content.path)
    }

    private var frontmatter: some View {
        SettingsCard {
            ForEach(view.frontmatter, id: \.key) { field in
                SettingsPlainRow {
                    OTHStack(alignment: .firstTextBaseline, spacing: .lg) {
                        Text(field.key).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                            .frame(width: scale(110), alignment: .leading)
                        Text(field.value).otFont(.body).foregroundStyle(Tokens.Colors.text)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
        }
    }

    // MARK: Inspector

    /// The Inherit / Shown / Hidden choice with its explanation, the properties and the files.
    private var inspector: some View {
        OTVStack(alignment: .leading, spacing: .lg) {
            OTVStack(alignment: .leading, spacing: .sm) {
                Text(view.choice.heading)
                    .otFont(.caption, weight: .semibold)
                    .foregroundStyle(Tokens.Colors.textMuted)
                    .accessibilityAddTraits(.isHeader)
                SkillChoiceControl(
                    name: view.choice.name, repositoryId: view.choice.repositoryId,
                    options: view.choice.options, canChange: view.choice.canChange, send: send
                )
                Text(view.choice.explanation).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                if !view.choice.canChange, let reason = view.choice.disabledReason {
                    Text(reason).otFont(.caption).foregroundStyle(Tokens.Colors.toneWarning)
                }
            }
            PropertyRows(title: view.propertiesHeading, rows: view.properties, send: send)
            if !view.files.isEmpty { filesSection }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private var filesSection: some View {
        OTVStack(alignment: .leading, spacing: .xs) {
            Text(view.filesHeading)
                .otFont(.caption, weight: .semibold)
                .foregroundStyle(Tokens.Colors.textMuted)
                .accessibilityAddTraits(.isHeader)
            ForEach(view.files, id: \.path) { file in
                Button { input(.selectFile(path: file.path)) } label: {
                    OTHStack(spacing: .sm) {
                        Text(file.path).otFont(.mono).foregroundStyle(Tokens.Colors.text).lineLimit(1)
                            .truncationMode(.middle)
                        OTSpacer(minLength: .sm)
                        Text(file.detail).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                            .lineLimit(1)
                    }
                    .otPadding(.vertical, .xs)
                    .otPadding(.horizontal, .sm)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        file.selected ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                        in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                    )
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(file.selected ? .isSelected : [])
            }
            if let note = view.filesNote {
                Text(note).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }
}

#if os(macOS)
private struct SkillRailRow: View {
    let row: SkillRowView
    let select: () -> Void

    var body: some View {
        Button(action: select) {
            OTHStack(spacing: .sm) {
                SkillDot(found: row.found, loaded: row.loaded)
                Text(row.name).otFont(.mono).lineLimit(1)
                OTSpacer(minLength: .sm)
                if let note = row.note {
                    Text(note).otFont(.caption).foregroundStyle(row.noteTone.color).lineLimit(1)
                }
            }
            .otPadding(.vertical, .xs)
            .otPadding(.horizontal, .sm)
            .background(
                row.current ? OTTheme.toneActive.opacity(Tokens.Opacity.selection) : .clear,
                in: RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!row.found)
        .accessibilityAddTraits(row.current ? .isSelected : [])
        .id(row.key)
    }
}
#endif

// MARK: - File body

/// What the open file is: rendered Markdown, numbered source, a notice, or a spinner.
private struct SkillBody: View {
    let content: SkillContentView
    let input: (RepositorySkillsInput) -> Void

    var body: some View {
        switch content.kind {
        case .loading:
            ProgressView().controlSize(.small)
        case .failed, .tooLarge, .notPreviewable:
            OTVStack(alignment: .leading, spacing: .sm) {
                if let notice = content.notice {
                    Text(notice).otFont(.body).foregroundStyle(Tokens.Colors.textMuted)
                }
                // Opening in the editor acts on the Mac's disk: a phone cannot.
                #if os(macOS)
                if let label = content.noticeActionLabel {
                    Button(label) { input(.openInEditor) }.buttonStyle(.bordered)
                }
                #endif
            }
        case .markdown where content.rendered:
            if let doc = content.markdown {
                MarkdownView(doc: doc).frame(maxWidth: .infinity, alignment: .leading)
            }
        case .markdown, .source:
            SkillSource(content: content)
        }
    }
}

/// The file's lines, each under its number: monospaced, selectable, scrolling sideways for a long
/// line, with no highlighting. The numbers are a column of their own, so a selection takes only text.
private struct SkillSource: View {
    let content: SkillContentView

    var body: some View {
        ScrollView(.horizontal) {
            OTHStack(alignment: .top, spacing: .md) {
                OTVStack(alignment: .trailing, spacing: .xxs) {
                    ForEach(content.sourceLines, id: \.number) { line in
                        Text(String(line.number)).otFont(.mono).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                .accessibilityHidden(true)
                OTVStack(alignment: .leading, spacing: .xxs) {
                    ForEach(content.sourceLines, id: \.number) { line in
                        // An empty line keeps its height with a no-break space.
                        Text(line.text.isEmpty ? "\u{00A0}" : line.text)
                            .otFont(.mono).foregroundStyle(Tokens.Colors.text)
                            .fixedSize(horizontal: true, vertical: false)
                    }
                }
                .textSelection(.enabled)
            }
            .otPadding(.md)
        }
        .background(Tokens.Colors.surfaceRaised, in: RoundedRectangle(cornerRadius: Tokens.Radius.md))
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.md).stroke(Tokens.Colors.border))
        .accessibilityLabel(content.path)
    }
}
