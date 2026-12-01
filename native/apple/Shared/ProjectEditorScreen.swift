// The project editor: name, description, abbreviation, colour (swatches, a native colour picker and
// a hex field), the picture, and save. Text edits go to the model as they are typed; the model
// validates and says what is wrong.

import SwiftUI
import UniformTypeIdentifiers
#if os(iOS)
import PhotosUI
#endif

struct ProjectEditorScreen: View {
    let view: ProjectEditorView
    let send: (Intent) -> Void
    @State private var name: String
    @State private var details: String
    @State private var abbreviation: String
    @State private var hex: String
    /// A picture picked here and not saved yet: the model does not hold pixels, this view does.
    @State private var preview: Data?
    /// Why a picked file could not be used (the model's own avatar error comes from the view).
    @State private var note: String?
    @State private var dropping = false
    #if os(iOS)
    @State private var photo: PhotosPickerItem?
    #endif

    init(view: ProjectEditorView, send: @escaping (Intent) -> Void) {
        self.view = view
        self.send = send
        _name = State(initialValue: view.name)
        _details = State(initialValue: view.description)
        _abbreviation = State(initialValue: view.abbreviation)
        _hex = State(initialValue: view.colorHex)
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: Tokens.Space.lg) {
                if let banner = view.banner { Banner(text: banner, tone: view.bannerTone) }
                previewRow
                field("Name") {
                    TextField("Name", text: $name).textFieldStyle(.roundedBorder)
                    FieldError(text: view.nameError)
                }
                field("Description") {
                    TextField("Description", text: $details, axis: .vertical)
                        .lineLimit(3...6)
                        .textFieldStyle(.roundedBorder)
                }
                field("Abbreviation") {
                    TextField("Abbreviation", text: $abbreviation, prompt: Text(view.abbreviationPlaceholder))
                        .textFieldStyle(.roundedBorder)
                        #if os(iOS)
                        .textInputAutocapitalization(.characters)
                        #endif
                    if let error = view.abbreviationError {
                        FieldError(text: error)
                    } else {
                        Text("Leave empty to use the first letters of the name.")
                            .otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
                    }
                }
                colour
                picture
                HStack(alignment: .top, spacing: Tokens.Space.lg) {
                    ReasonButton(
                        title: view.saving ? "Saving…" : "Save", enabled: view.canSave,
                        reason: view.saveDisabledReason, prominent: true
                    ) { send(.saveProject) }
                    Button("Cancel") { send(.back) }.buttonStyle(.bordered).disabled(view.saving)
                }
            }
            .padding(Tokens.Space.lg)
            .frame(maxWidth: 640, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .onChange(of: name) { _, new in if new != view.name { send(.setProjectName(name: new)) } }
        .onChange(of: details) { _, new in
            if new != view.description { send(.setProjectDescription(description: new)) }
        }
        .onChange(of: abbreviation) { _, new in
            if new != view.abbreviation { send(.setProjectAbbreviation(abbreviation: new)) }
        }
        // A swatch, the picker or shuffle changed the colour: show it in the hex field.
        .onChange(of: view.colorHex) { _, new in if new != hex { hex = new } }
    }

    private func field<Content: View>(
        _ label: String, @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: Tokens.Space.xs) {
            Text(label).otFont(.caption, weight: .semibold).foregroundStyle(Tokens.Colors.textMuted)
            content()
        }
        .otFont(.body)
    }

    private var previewRow: some View {
        HStack(spacing: Tokens.Space.md) {
            ProjectBadgeView(
                badge: view.badge, size: .large, preview: view.avatar == .pending ? preview : nil
            )
            if name.trimmingCharacters(in: .whitespaces).isEmpty {
                Text("Untitled project").otFont(.headline).foregroundStyle(Tokens.Colors.textMuted)
            } else {
                Text(name).otFont(.headline).foregroundStyle(Tokens.Colors.text)
            }
        }
    }

    // MARK: Colour

    private var colour: some View {
        field("Colour") {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 36), spacing: Tokens.Space.sm)],
                      alignment: .leading, spacing: Tokens.Space.sm) {
                ForEach(view.swatches, id: \.colorHex) { swatch in
                    Button { send(.setProjectColor(hex: swatch.colorHex)) } label: {
                        ZStack {
                            RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                                .fill(Color(hex: swatch.colorHex) ?? Tokens.Colors.toneNeutral)
                            if swatch.selected {
                                Image(systemName: "checkmark").font(.system(size: 14, weight: .bold))
                                    .foregroundStyle(Color(hex: swatch.textColorHex) ?? .white)
                            }
                        }
                        .frame(width: 36, height: 36)
                        .overlay(
                            RoundedRectangle(cornerRadius: Tokens.Radius.sm)
                                .stroke(swatch.selected ? Tokens.Colors.text : Tokens.Colors.border,
                                        lineWidth: swatch.selected ? 2 : 1)
                        )
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(swatch.colorHex)
                    .accessibilityAddTraits(swatch.selected ? .isSelected : [])
                }
            }
            HStack(spacing: Tokens.Space.md) {
                ColorPicker("Custom colour", selection: Binding(
                    get: { Color(hex: view.colorHex) ?? Tokens.Colors.toneNeutral },
                    set: { picked in
                        let value = picked.hexString
                        if value != view.colorHex { send(.setProjectColor(hex: value)) }
                    }
                ), supportsOpacity: false)
                .fixedSize()
                TextField("Colour as a hex code", text: $hex, prompt: Text("#RRGGBB"))
                    .textFieldStyle(.roundedBorder)
                    .frame(maxWidth: 140)
                    .onChange(of: hex) { _, new in if new != view.colorHex { send(.setProjectColor(hex: new)) } }
                Button("Shuffle") { send(.shuffleProjectColor(seed: newSeed())) }.buttonStyle(.bordered)
            }
            if let error = view.colorError {
                FieldError(text: error)
            } else if view.customColor {
                Text("A custom colour.").otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
            }
        }
    }

    // MARK: Picture

    private var picture: some View {
        field("Picture") {
            HStack(spacing: Tokens.Space.md) {
                chooser
                Button("Remove picture") {
                    preview = nil
                    note = nil
                    send(.removeProjectAvatar)
                }
                .buttonStyle(.bordered)
                .disabled(!view.canRemoveAvatar)
            }
            switch view.avatar {
            case .pending: caption("A new picture, saved with the project.")
            case .removed: caption("The picture is removed when you save.")
            default:
                caption("Scaled to at most \(AvatarPreparer.maxSide) px."
                    + (dropMessage))
            }
            FieldError(text: note ?? view.avatarError)
        }
        #if os(macOS)
        .dropDestination(for: URL.self) { urls, _ in
            guard view.canSetAvatar, let url = urls.first else { return false }
            loadFile(url)
            return true
        } isTargeted: { dropping = $0 }
        .overlay(RoundedRectangle(cornerRadius: Tokens.Radius.sm)
            .stroke(Tokens.Colors.toneActive, lineWidth: dropping ? 2 : 0))
        #endif
    }

    private var dropMessage: String {
        #if os(macOS)
        " You can also drop an image here."
        #else
        ""
        #endif
    }

    private func caption(_ text: String) -> some View {
        Text(text).otFont(.caption).foregroundStyle(Tokens.Colors.textMuted)
    }

    @ViewBuilder private var chooser: some View {
        #if os(iOS)
        PhotosPicker(selection: $photo, matching: .images) { Text("Choose image…") }
            .buttonStyle(.bordered)
            .disabled(!view.canSetAvatar)
            .onChange(of: photo) { _, item in
                guard let item else { return }
                photo = nil
                Task {
                    if let data = try? await item.loadTransferable(type: Data.self) {
                        await prepare(data)
                    } else {
                        note = "That picture could not be read."
                    }
                }
            }
        #else
        Button("Choose image…") { chooseFile() }
            .buttonStyle(.bordered)
            .disabled(!view.canSetAvatar)
        #endif
    }

    #if os(macOS)
    private func chooseFile() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .webP]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        panel.message = "Choose a picture for the project"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        loadFile(url)
    }

    private func loadFile(_ url: URL) {
        Task {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            guard let data = try? Data(contentsOf: url, options: .mappedIfSafe) else {
                note = "That file could not be read."
                return
            }
            await prepare(data)
        }
    }
    #endif

    /// Downscales off the main thread, then shows it and sends it to the model.
    private func prepare(_ data: Data) async {
        let result = await Task.detached(priority: .userInitiated) { AvatarPreparer.prepare(data) }.value
        switch result {
        case let .success(prepared):
            preview = prepared.bytes
            note = nil
            send(.setProjectAvatar(mime: prepared.mime, bytes: prepared.bytes))
        case let .failure(failure):
            note = failure.message
        }
    }
}
