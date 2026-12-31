import MaktabKit
import MaktabMobile
import SwiftUI

struct ViewerView: View {
    private enum Panel: Identifiable {
        case edit, studio, signatures
        var id: Self { self }
    }

    private struct Offer: Identifiable {
        let file: URL
        let inkLeftOut: Int
        var id: URL { file }
    }

    let model: ViewerModel
    let app: AppModel
    /// Pages are dark in the dark theme, and one button turns them.
    @State private var turned = false
    @State private var pen = false
    @State private var page = 0
    @State private var panel: Panel?
    @State private var offer: Offer?
    @State private var exporting = false
    @State private var note: String?
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    private var surfaces: [SurfaceInfo] { model.info.surfaces }
    private var sheets: Bool { surfaces.first?.sheet == true }
    private var darkPages: Bool { palette.dark != turned }

    var body: some View {
        VStack(spacing: 0) {
            top
            if model.info.partial { notice(words(.incomplete)) }
            if let failure = model.failure {
                notice(words(failure))
                palette.desk
            } else {
                Paper(
                    model: model,
                    info: model.info,
                    dark: darkPages,
                    pen: pen && !model.info.partial,
                    only: sheets ? page : nil,
                    onPage: { if !sheets { page = $0 } },
                    onRefused: tell
                )
                .background(palette.desk)
            }
            bottom
        }
        .background(palette.ground)
        .notes($note)
        .onChange(of: palette.dark) { turned = false }
        .sheet(item: $panel) { panel in
            Group {
                switch panel {
                case .edit: EditView(model: model)
                case .studio:
                    // The paper stays in view above it.
                    StudioView(model: model, page: page, refused: tell).presentationDetents([.medium, .large])
                case .signatures: SignView(model: model, region: app.settings.region)
                }
            }
            .dressed(app.settings)
            .preferredColorScheme(app.settings.appearance.scheme)
        }
        .sheet(item: $offer) { made in
            FileSaver(file: made.file) { saved in
                offer = nil
                if saved { note = words(made.inkLeftOut > 0 ? .inkLeftOut : .exported) }
            }
            .ignoresSafeArea()
            .onDisappear { try? FileManager.default.removeItem(at: made.file.deletingLastPathComponent()) }
        }
    }

    private var top: some View {
        TopBar {
            ToolButton(icon: "chevron.backward", name: .back) { app.goHome() }
            Text(model.title).font(.headline).lineLimit(1).truncationMode(.middle).accessibilityAddTraits(.isHeader)
        } trailing: {
            if model.history.canUndo || model.history.canRedo {
                ToolButton(icon: "arrow.uturn.backward", name: .undoEdit) { step(model.undoEdit) }
                    .disabled(!model.history.canUndo)
                ToolButton(icon: "arrow.uturn.forward", name: .redoEdit) { step(model.redoEdit) }
                    .disabled(!model.history.canRedo)
            }
            ToolButton(icon: "circle.lefthalf.filled", name: .pageColour, on: darkPages) { turned.toggle() }
            if model.info.exports.count == 1 {
                ToolButton(icon: "square.and.arrow.down", name: .export) { export() }.disabled(exporting)
            } else {
                Menu {
                    ForEach(model.info.exports, id: \.suffix) { choice in
                        Button(words(.export) + " · " + choice.suffix.uppercased()) { export(choice.suffix) }
                    }
                } label: {
                    Image(systemName: "square.and.arrow.down").frame(width: 44, height: 44)
                }
                .accessibilityLabel(words(.export))
                .disabled(exporting)
            }
        }
    }

    private var bottom: some View {
        VStack(spacing: 0) {
            if sheets, surfaces.count > 1 { tabs }
            HStack(spacing: 4) {
                // A document that is not whole is only shown.
                if !model.info.partial {
                    ToolButton(icon: "pencil.tip", name: .pen, on: pen) { pen.toggle() }
                    if !model.strokes.isEmpty {
                        ToolButton(icon: "arrow.uturn.backward", name: .undo) { Task { await model.undoStroke() } }
                    }
                }
                if model.info.editable {
                    ToolButton(icon: "character.cursor.ibeam", name: .edit) { panel = .edit }
                }
                // The look of a paragraph is changed where its text is.
                if model.info.studio, let tool = model.info.engine.studio {
                    ToolButton(icon: tool.icon, name: tool.name) { panel = .studio }
                }
                if let summary = model.signatures {
                    SignatureBadge(summary: summary) { panel = .signatures }
                }
                Spacer(minLength: 8)
                if let save = model.save { SaveBadge(save: save) }
                if !sheets, surfaces.count > 1 {
                    Text(words(.pageCount, page + 1, surfaces.count))
                        .font(.subheadline.monospacedDigit())
                        .padding(.horizontal, 8)
                        .accessibilityIdentifier("page")
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 4)
        }
        .background(palette.raised)
    }

    private var tabs: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 4) {
                ForEach(surfaces.indices, id: \.self) { index in
                    Button { page = index } label: {
                        Text(words(.sheet, index + 1))
                            .font(.subheadline.weight(.medium))
                            .padding(.horizontal, 14)
                            .frame(minHeight: 36)
                            .foregroundStyle(index == page ? palette.onFill : palette.text)
                            .background(index == page ? palette.fill : .clear, in: .rect(cornerRadius: 10))
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(index == page ? .isSelected : [])
                }
            }
            .padding(.horizontal, 8)
            .padding(.top, 6)
        }
    }

    private func notice(_ text: String) -> some View {
        Text(text)
            .font(.callout)
            .foregroundStyle(palette.onAlarm)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 16)
            .padding(.vertical, 10)
            .background(palette.alarm)
            .accessibilityIdentifier("notice")
    }

    private func export(_ suffix: String? = nil) {
        exporting = true
        Task {
            do {
                let made = try await model.export(suffix: suffix)
                offer = Offer(file: made.file, inkLeftOut: made.inkLeftOut)
            } catch {
                tell(error)
            }
            exporting = false
        }
    }

    private func step(_ work: @escaping @MainActor () async throws -> Void) {
        Task {
            do { try await work() } catch { tell(error) }
        }
    }

    private func tell(_ error: any Error) { note = words.refusal(error) }
}

/// Whether changes are only on this device, and how many wait to be sent.
private struct SaveBadge: View {
    let save: SaveReport
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: save.synced ? "checkmark.icloud" : "internaldrive").foregroundStyle(palette.accent)
            Text(words.language.rtl ? save.labelAr : save.labelEn).lineLimit(1)
        }
        .font(.subheadline)
        .padding(.horizontal, 6)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("saved")
    }
}
