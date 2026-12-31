import MaktabKit
import MaktabMobile
import SwiftUI

extension EngineKind {
    /// The icon and the name of what can be changed in this kind of document besides its text.
    var studio: (icon: String, name: Word)? {
        switch self {
        case .nosos: nil
        case .jadawel: ("tablecells", .fillTools)
        case .shara2e7: ("rectangle.stack", .slideTools)
        case .rosoom: ("square.3.layers.3d", .layerTools)
        case .wathaeq: ("list.bullet.rectangle", .formTools)
        }
    }
}

/// Runs the changes of the sheet, and says why one was not made.
@MainActor
@Observable
final class Studio {
    let model: ViewerModel
    var note: String?
    @ObservationIgnored var words = Words(.english)

    init(model: ViewerModel) { self.model = model }

    func attempt(_ work: @escaping @MainActor () async throws -> Void) {
        Task {
            do {
                note = nil
                try await work()
            } catch {
                note = words.refusal(error)
            }
        }
    }

    func change(_ command: StudioCommand, then done: @escaping @MainActor () -> Void = {}) {
        attempt { [model] in
            try await model.change(command)
            done()
        }
    }
}

struct StudioView: View {
    let page: Int
    /// For what goes wrong after the sheet is gone.
    let refused: @MainActor (any Error) -> Void
    @State private var studio: Studio
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette
    @Environment(\.dismiss) private var dismiss

    init(model: ViewerModel, page: Int, refused: @escaping @MainActor (any Error) -> Void) {
        self.page = page
        self.refused = refused
        _studio = State(initialValue: Studio(model: model))
    }

    private var model: ViewerModel { studio.model }

    var body: some View {
        VStack(spacing: 0) {
            TopBar {
                Text(words(model.info.engine.studio?.name ?? .edit))
                    .font(.headline)
                    .padding(.leading, 12)
                    .accessibilityAddTraits(.isHeader)
            } trailing: {
                ToolButton(icon: "arrow.uturn.backward", name: .undoEdit) { studio.attempt(model.undoEdit) }
                    .disabled(!model.history.canUndo)
                ToolButton(icon: "arrow.uturn.forward", name: .redoEdit) { studio.attempt(model.redoEdit) }
                    .disabled(!model.history.canRedo)
                ToolButton(icon: "xmark", name: .close) { dismiss() }
            }
            if let note = studio.note {
                Text(note)
                    .font(.callout)
                    .foregroundStyle(palette.soft)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 20)
                    .padding(.vertical, 6)
                    .accessibilityIdentifier("studio-note")
                    .task(id: note) { AccessibilityNotification.Announcement(note).post() }
            }
            switch model.info.engine {
            case .jadawel: FillPart(studio: studio, sheet: page)
            case .shara2e7: SlidePart(studio: studio, page: page)
            case .rosoom: LayerPart(studio: studio, page: page)
            case .wathaeq: FormPart(studio: studio, refused: refused)
            case .nosos: EmptyView()
            }
        }
        .frame(maxHeight: .infinity, alignment: .top)
        .background(palette.ground)
        .onAppear { studio.words = words }
    }
}

/// Longest name that can be typed. In Arabic it stays inside the 128 bytes of the core.
private let mostName = 40

/// A line to type in, with its name above.
struct NamedField: View {
    let name: String
    @Binding var text: String
    @Environment(\.palette) private var palette

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(name).font(.subheadline).foregroundStyle(palette.soft)
            TextField(name, text: $text, prompt: Text(verbatim: ""))
                .padding(12)
                .background(palette.card, in: .rect(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(palette.edge))
        }
    }
}

// MARK: Cells

private struct FillPart: View {
    let studio: Studio
    let sheet: Int
    @State private var from = ""
    @State private var to = ""
    @Environment(\.words) private var words

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            NamedField(name: words(.fillFrom), text: $from).accessibilityIdentifier("fill-from")
            NamedField(name: words(.fillTo), text: $to).accessibilityIdentifier("fill-to")
            HStack(spacing: 10) {
                Button(words(.fillCopy)) { fill(series: false) }
                Button(words(.fillSeries)) { fill(series: true) }
            }
            .buttonStyle(Filled())
            .disabled(from.isEmpty || to.isEmpty)
        }
        .textInputAutocapitalization(.characters)
        .autocorrectionDisabled()
        .padding(20)
    }

    private func fill(series: Bool) {
        guard let last = CellPlace(to), let command = CellRange(from)?.fill(sheet: sheet, to: last, series: series) else {
            studio.note = words(.fillWrong)
            return
        }
        studio.change(command) { studio.note = words(.fillDone) }
    }
}

// MARK: Slides

private struct SlidePart: View {
    private struct Seen: Equatable {
        let slide: Int
        let count: Int
        let changes: Int
    }

    let studio: Studio
    @State private var wanted: Int
    @State private var chosen: UInt32?
    @State private var objects: [SlideObject]?
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    init(studio: Studio, page: Int) {
        self.studio = studio
        _wanted = State(initialValue: page)
    }

    private var count: Int { studio.model.info.surfaces.count }
    private var slide: Int { max(0, min(wanted, count - 1)) }
    private var at: UInt32 { UInt32(slide) }

    var body: some View {
        VStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 2) {
                    ToolButton(icon: "chevron.backward", name: .slidePrevious) { show(slide - 1) }.disabled(slide == 0)
                    Text(words(.slideNow, slide + 1, count)).font(.subheadline.monospacedDigit()).accessibilityIdentifier("slide")
                    ToolButton(icon: "chevron.forward", name: .slideNext) { show(slide + 1) }.disabled(slide >= count - 1)
                    Spacer(minLength: 16)
                    ToolButton(icon: "arrow.backward.to.line", name: .slideEarlier) { move(to: slide - 1) }.disabled(slide == 0)
                    ToolButton(icon: "arrow.forward.to.line", name: .slideLater) { move(to: slide + 1) }.disabled(slide >= count - 1)
                    ToolButton(icon: "plus.square.on.square", name: .slideCopy) {
                        let next = slide + 1
                        studio.change(.duplicateSlide(slide: at)) { show(next) }
                    }
                    ToolButton(icon: "trash", name: .slideDelete) {
                        studio.change(.deleteSlide(slide: at)) { chosen = nil }
                    }
                    .disabled(count < 2)
                }
                .padding(.horizontal, 12)
            }
            if let one = objects?.first(where: { $0.object == chosen }) { nudges(one) }
            if objects?.isEmpty == true { Text(words(.objectsEmpty)).padding(20) }
            List(objects ?? [], id: \.object) { one in
                Button { chosen = chosen == one.object ? nil : one.object } label: { row(one) }
                    .accessibilityIdentifier("object")
                    .accessibilityAddTraits(chosen == one.object ? .isSelected : [])
                    .listRowBackground(chosen == one.object ? palette.raised : Color.clear)
                    .listRowSeparatorTint(palette.line)
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
        }
        .task(id: Seen(slide: slide, count: count, changes: studio.model.changes)) {
            let now = (try? await studio.model.objects(slide: slide)) ?? []
            if !Task.isCancelled { objects = now }
        }
    }

    private func row(_ one: SlideObject) -> some View {
        HStack(spacing: 12) {
            Text(words(one.kind.name)).foregroundStyle(palette.soft)
            Text(one.text).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
        }
        .foregroundStyle(palette.text)
        .padding(.vertical, 6)
    }

    private func nudges(_ one: SlideObject) -> some View {
        // Big enough to be seen, small enough to be exact.
        let step = Float((studio.model.info.surfaces.indices.contains(slide) ? studio.model.info.surfaces[slide].width : 960) / 48)
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 2) {
                nudge("arrow.left", .objectLeft, one, x: -step)
                nudge("arrow.right", .objectRight, one, x: step)
                nudge("arrow.up", .objectUp, one, y: -step)
                nudge("arrow.down", .objectDown, one, y: step)
                nudge("arrow.left.and.right", .objectWider, one, width: step)
                nudge("arrow.right.and.line.vertical.and.arrow.left", .objectNarrower, one, width: -step)
                    .disabled(one.width < 2 * step)
                nudge("arrow.up.and.down", .objectTaller, one, height: step)
                nudge("arrow.down.and.line.horizontal.and.arrow.up", .objectShorter, one, height: -step)
                    .disabled(one.height < 2 * step)
            }
            .padding(.horizontal, 12)
        }
    }

    private func nudge(
        _ icon: String, _ name: Word, _ one: SlideObject, x: Float = 0, y: Float = 0, width: Float = 0, height: Float = 0
    ) -> some View {
        ToolButton(icon: icon, name: name) {
            studio.change(.placeObject(
                slide: at, object: one.object,
                x: one.x + x, y: one.y + y, width: one.width + width, height: one.height + height
            ))
        }
    }

    private func show(_ next: Int) {
        wanted = next
        chosen = nil
        objects = nil
    }

    private func move(to next: Int) {
        studio.change(.moveSlide(from: at, to: UInt32(next))) { wanted = next }
    }
}

extension ObjectKind {
    fileprivate var name: Word {
        switch self {
        case .shape: .objectShape
        case .table: .objectTable
        case .picture: .objectPicture
        case .chart: .objectChart
        case .other: .objectOther
        }
    }
}

// MARK: Layers

private struct LayerPart: View {
    let studio: Studio
    let page: Int
    @State private var layers: [LayerInfo] = []
    @State private var name = ""
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    private static let ways: [(ArrangeWay, Word)] = [
        (.topDown, .arrangeTopDown), (.leftToRight, .arrangeLeftToRight), (.rightToLeft, .arrangeRightToLeft),
        (.tree, .arrangeTree), (.organization, .arrangeOrganization), (.circle, .arrangeCircle),
        (.organic, .arrangeOrganic), (.mindMap, .arrangeMindMap), (.compact, .arrangeCompact),
    ]

    private var at: UInt32 { UInt32(page) }

    var body: some View {
        VStack(spacing: 0) {
            HStack(alignment: .bottom, spacing: 4) {
                NamedField(name: words(.layerName), text: $name).onSubmit(add)
                ToolButton(icon: "plus", name: .layerAdd, action: add).disabled(blank)
                Menu {
                    ForEach(Self.ways.indices, id: \.self) { index in
                        Button(words(Self.ways[index].1)) { studio.change(.arrangeShapes(page: at, way: Self.ways[index].0)) }
                    }
                } label: {
                    Image(systemName: "point.3.connected.trianglepath.dotted").frame(width: 44, height: 44).foregroundStyle(palette.text)
                }
                .accessibilityLabel(words(.arrange))
                .accessibilityIdentifier("arrange")
            }
            .padding(.horizontal, 20)
            .padding(.vertical, 8)
            List(Array(layers.enumerated()), id: \.offset) { index, layer in
                row(index, layer).listRowBackground(Color.clear).listRowSeparatorTint(palette.line)
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
        }
        .task(id: studio.model.changes) {
            let now = (try? await studio.model.layers(page: page)) ?? []
            if !Task.isCancelled { layers = now }
        }
    }

    private func row(_ index: Int, _ layer: LayerInfo) -> some View {
        func change(hidden: Bool, locked: Bool) {
            studio.change(.changeLayer(page: at, layer: UInt32(index), name: layer.name, hidden: hidden, locked: locked))
        }
        return HStack(spacing: 4) {
            VStack(alignment: .leading, spacing: 2) {
                Text(layer.name.isEmpty ? words(.layerFirst, index + 1) : layer.name).lineLimit(1)
                Text(words(.layerItems, Int(layer.items))).font(.footnote).foregroundStyle(palette.soft)
            }
            Spacer(minLength: 8)
            ToolButton(icon: layer.hidden ? "eye.slash" : "eye", name: layer.hidden ? .layerShow : .layerHide, on: layer.hidden) {
                change(hidden: !layer.hidden, locked: layer.locked)
            }
            ToolButton(icon: layer.locked ? "lock" : "lock.open", name: layer.locked ? .layerUnlock : .layerLock, on: layer.locked) {
                change(hidden: layer.hidden, locked: !layer.locked)
            }
        }
    }

    private var blank: Bool { name.allSatisfy(\.isWhitespace) }

    private func add() {
        guard !blank else { return }
        let named = String(name.trimmingCharacters(in: .whitespaces).prefix(mostName))
        studio.change(.addLayer(page: at, name: named)) { name = "" }
    }
}
