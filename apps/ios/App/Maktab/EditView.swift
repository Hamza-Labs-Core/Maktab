import MaktabKit
import MaktabMobile
import SwiftUI
import UIKit

/// Choose a paragraph or a cell and type. Every finished word is saved at once.
struct EditView: View {
    let model: ViewerModel
    @State private var blocks: [EditBlock]?
    @State private var chosen: Int?
    @State private var note: String?
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        Group {
            if let chosen, let block = blocks?[chosen] {
                EditorView(model: model, block: block) { note = words.refusal($0) } done: { block in
                    blocks?[chosen] = block
                    self.chosen = nil
                }
            } else {
                list
            }
        }
        .background(palette.ground)
        .notes($note)
        .task {
            do {
                blocks = try await model.blocks()
            } catch {
                blocks = []
                note = words.refusal(error)
            }
        }
    }

    private var list: some View {
        VStack(spacing: 0) {
            TopBar {
                Text(words(blocks?.isEmpty == true ? .editEmpty : .editHint)).font(.headline).padding(.leading, 12)
            } trailing: {
                ToolButton(icon: "xmark", name: .close) { dismiss() }
            }
            List(Array((blocks ?? []).enumerated()), id: \.offset) { index, block in
                Button { chosen = index } label: { row(block) }
                    .accessibilityIdentifier("block")
                    .listRowBackground(Color.clear)
                    .listRowSeparatorTint(palette.line)
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
        }
    }

    private func row(_ block: EditBlock) -> some View {
        HStack(spacing: 12) {
            if let cell = block.target.cellName {
                Text(cell).font(.subheadline.monospacedDigit()).foregroundStyle(palette.soft).frame(minWidth: 36, alignment: .leading)
            }
            Text(block.text)
                .lineLimit(2)
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                // The direction of the paragraph and not of the app.
                .environment(\.layoutDirection, block.rtl ? .rightToLeft : .leftToRight)
        }
        .foregroundStyle(palette.text)
        .padding(.vertical, 6)
    }
}

/// Saves the text of one block while it is typed, one edit after the other, each on top of the
/// text that the last one left.
@MainActor
@Observable
final class Editor {
    private(set) var block: EditBlock
    /// Another number means that the text view must take `text`.
    private(set) var version = 0
    var text: String { input.text }
    /// The letters that are chosen now.
    private(set) var chosen = NSRange(location: 0, length: 0)

    @ObservationIgnored private var input: TextInput
    @ObservationIgnored private var composing = false
    @ObservationIgnored private var last: Task<Bool, Never>?
    @ObservationIgnored let model: ViewerModel
    @ObservationIgnored let refused: (any Error) -> Void

    init(model: ViewerModel, block: EditBlock, refused: @escaping (any Error) -> Void) {
        self.model = model
        self.block = block
        self.refused = refused
        input = TextInput(block.text)
    }

    func typed(_ text: String, composing: Bool) {
        self.composing = composing
        if input.typed(text, composing: composing) != nil { save() }
    }

    func chose(_ range: NSRange) {
        if range != chosen { chosen = range }
    }

    /// Change the look. What is typed goes first, so both sides count the same letters.
    func change(_ command: StudioCommand) {
        Task {
            guard await save(all: true).value else { return }
            do {
                guard try await model.change(command) else { return }
                let now = try await model.block(block.target)
                // Another direction of the paragraph is another one of the text view.
                if now.rtl != block.rtl { version += 1 }
                block = now
            } catch {
                refused(error)
            }
        }
    }

    /// True when the document has the text. `all` also saves a word that is not finished.
    @discardableResult
    func save(all: Bool = false) -> Task<Bool, Never> {
        let before = last
        let next = Task { () -> Bool in
            _ = await before?.value
            // The keyboard began another word meanwhile. Its end saves both.
            guard all || !composing, let pending = input.pending else { return true }
            do {
                block = try await model.edit(block, pending)
                input.accepted(block.text)
                return true
            } catch {
                input.refused()
                version += 1
                refused(error)
                return false
            }
        }
        last = next
        return next
    }
}

private struct EditorView: View {
    @State private var editor: Editor
    let done: (EditBlock) -> Void
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    init(model: ViewerModel, block: EditBlock, refused: @escaping (any Error) -> Void, done: @escaping (EditBlock) -> Void) {
        _editor = State(initialValue: Editor(model: model, block: block, refused: refused))
        self.done = done
    }

    var body: some View {
        VStack(spacing: 0) {
            TopBar {
                Text(editor.block.target.cellName ?? words(.editText)).font(.headline).padding(.leading, 12)
            } trailing: {
                ToolButton(icon: "checkmark", name: .close) {
                    Task { if await editor.save(all: true).value { done(editor.block) } }
                }
            }
            if case let .paragraph(paragraph) = editor.block.target, editor.model.info.studio {
                LookBar(editor: editor, paragraph: paragraph)
            }
            TextArea(editor: editor, rtl: editor.block.rtl, version: editor.version)
                .background(palette.card, in: .rect(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(palette.accent, lineWidth: 1.5))
                .padding(16)
        }
        // Pulled down with a word half written.
        .onDisappear { editor.save(all: true) }
    }
}

/// A text view that tells whether the keyboard still composes. SwiftUI does not say that.
private struct TextArea: UIViewRepresentable {
    let editor: Editor
    let rtl: Bool
    let version: Int

    func makeCoordinator() -> Coordinator { Coordinator(editor) }

    func makeUIView(context: Context) -> UITextView {
        let view = UITextView()
        view.backgroundColor = .clear
        view.textContainerInset = UIEdgeInsets(top: 14, left: 10, bottom: 14, right: 10)
        view.adjustsFontForContentSizeCategory = true
        view.accessibilityIdentifier = "editor"
        fill(view)
        view.delegate = context.coordinator
        Task { view.becomeFirstResponder() }
        return view
    }

    func updateUIView(_ view: UITextView, context: Context) {
        guard context.coordinator.version != version else { return }
        context.coordinator.version = version
        fill(view)
    }

    private func fill(_ view: UITextView) {
        let paragraph = NSMutableParagraphStyle()
        // The direction of the paragraph and not of the app, or the full stop jumps.
        paragraph.baseWritingDirection = rtl ? .rightToLeft : .leftToRight
        paragraph.alignment = rtl ? .right : .left
        let look: [NSAttributedString.Key: Any] = [
            .font: UIFont.preferredFont(forTextStyle: .body),
            .foregroundColor: UIColor.label,
            .paragraphStyle: paragraph,
        ]
        view.attributedText = NSAttributedString(string: editor.text, attributes: look)
        view.typingAttributes = look
    }

    final class Coordinator: NSObject, UITextViewDelegate {
        private let editor: Editor
        var version = 0

        init(_ editor: Editor) { self.editor = editor }

        func textViewDidChange(_ view: UITextView) { report(view) }
        // A word may also end without a change of its letters.
        func textViewDidChangeSelection(_ view: UITextView) { report(view) }

        private func report(_ view: UITextView) {
            editor.typed(view.text, composing: view.markedTextRange != nil)
            editor.chose(view.selectedRange)
        }
    }
}
