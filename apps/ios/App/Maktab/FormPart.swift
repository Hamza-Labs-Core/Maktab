import MaktabKit
import MaktabMobile
import SwiftUI

/// The fields of a PDF form, one below the other.
struct FormPart: View {
    let studio: Studio
    let refused: @MainActor (any Error) -> Void
    @State private var form: FormInfo?
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 18) {
                if let form {
                    HStack {
                        if form.missing > 0 {
                            Text(words(.formMissing, Int(form.missing))).foregroundStyle(palette.soft).accessibilityIdentifier("form-missing")
                        }
                        Spacer(minLength: 8)
                        ToolButton(icon: "trash", name: .formClear) { studio.change(.clearForm) }
                    }
                    if form.more { Text(words(.formMore)).foregroundStyle(palette.soft) }
                    ForEach(Array(form.fields.enumerated()), id: \.offset) { index, field in
                        FieldPart(studio: studio, at: UInt32(index), field: field, refused: refused)
                    }
                }
            }
            .padding(.horizontal, 20)
            .padding(.bottom, 24)
        }
        .scrollDismissesKeyboard(.interactively)
        .task(id: studio.model.changes) {
            do {
                let now = try await studio.model.form()
                if !Task.isCancelled { form = now }
            } catch {
                studio.note = words.refusal(error)
            }
        }
    }
}

private struct FieldPart: View {
    let studio: Studio
    let at: UInt32
    let field: FormFieldInfo
    let refused: @MainActor (any Error) -> Void
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    /// The name of a field, and whether it must be filled in.
    private var name: String { field.required ? field.label + " · " + words(.formRequired) : field.label }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            switch field.kind {
            case .text:
                FieldText(studio: studio, at: at, field: field, name: name, refused: refused)
            case .checkBox where field.buttons <= 1:
                choice(name, on: field.marked != nil, icons: ("square", "checkmark.square.fill")) {
                    mark(field.marked == nil ? 0 : nil)
                }
            case .checkBox, .radio:
                Text(name).font(.subheadline).foregroundStyle(palette.soft)
                ForEach(0..<Int(field.buttons), id: \.self) { button in
                    let on = field.marked == UInt32(button)
                    let title = field.options.indices.contains(button) ? field.options[button] : words(.formBox, button + 1)
                    choice(title, on: on, icons: ("circle", "largecircle.fill.circle")) {
                        // Only a box can be turned off again.
                        mark(on && field.kind == .checkBox ? nil : UInt32(button))
                    }
                }
            case .combo, .itemList:
                if field.freeText, field.kind == .combo {
                    FieldText(studio: studio, at: at, field: field, name: name, refused: refused)
                } else {
                    Text(name).font(.subheadline).foregroundStyle(palette.soft)
                }
                if field.multiple { several } else { one }
            }
        }
        .disabled(field.readOnly)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("field")
    }

    private var several: some View {
        ForEach(field.options.indices, id: \.self) { index in
            let item = UInt32(index)
            let on = field.items.contains(item)
            choice(field.options[index], on: on, icons: ("square", "checkmark.square.fill")) {
                choose(on ? field.items.filter { $0 != item } : (field.items + [item]).sorted())
            }
        }
    }

    private var one: some View {
        Menu {
            ForEach(field.options.indices, id: \.self) { index in
                Button(field.options[index]) {
                    if field.kind == .combo {
                        studio.change(.fillText(field: at, text: field.options[index]))
                    } else {
                        choose([UInt32(index)])
                    }
                }
            }
        } label: {
            HStack {
                Text(chosen ?? words(.formChoose))
                Image(systemName: "chevron.up.chevron.down").font(.footnote)
            }
            .foregroundStyle(palette.accent)
            .frame(minHeight: 44)
        }
        .accessibilityLabel(name)
        .accessibilityValue(chosen ?? "")
    }

    private var chosen: String? {
        // A drop-down list keeps the text of what was chosen.
        if field.kind == .combo { return field.text.isEmpty ? nil : field.text }
        guard let item = field.items.first, field.options.indices.contains(Int(item)) else { return nil }
        let text = field.options[Int(item)]
        return text.isEmpty ? nil : text
    }

    private func choice(_ title: String, on: Bool, icons: (String, String), action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: on ? icons.1 : icons.0).foregroundStyle(on ? palette.accent : palette.soft)
                Text(title).multilineTextAlignment(.leading)
            }
            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(on ? .isSelected : [])
    }

    private func mark(_ button: UInt32?) { studio.change(.markBox(field: at, button: button)) }
    private func choose(_ items: [UInt32]) { studio.change(.chooseItems(field: at, items: items)) }
}

/// A field for typed text. It is saved when the person goes on to something else.
private struct FieldText: View {
    let studio: Studio
    let at: UInt32
    let field: FormFieldInfo
    let name: String
    let refused: @MainActor (any Error) -> Void
    @State private var value: String
    @State private var issue: FieldIssue?
    /// The text that `issue` is about. The answer comes a moment after the text was typed.
    @State private var checked: String?
    @FocusState private var focused: Bool
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    init(studio: Studio, at: UInt32, field: FormFieldInfo, name: String, refused: @escaping @MainActor (any Error) -> Void) {
        self.studio = studio
        self.at = at
        self.field = field
        self.name = name
        self.refused = refused
        _value = State(initialValue: field.text)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(name).font(.subheadline).foregroundStyle(palette.soft)
            TextField(name, text: $value, prompt: Text(verbatim: ""), axis: field.multiline ? .vertical : .horizontal)
                .focused($focused)
                .padding(12)
                .background(palette.card, in: .rect(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(issue == nil ? palette.edge : palette.onAlarm))
                .accessibilityIdentifier("field-text")
                .onSubmit(save)
            if let issue {
                Text(words(issue.words)).font(.footnote).foregroundStyle(palette.onAlarm).accessibilityIdentifier("field-issue")
            }
        }
        .task(id: value) {
            guard value != field.text else {
                issue = nil
                return
            }
            let next = try? await studio.model.check(field: at, text: value)
            if !Task.isCancelled {
                issue = next
                checked = value
            }
        }
        .onChange(of: focused) { if !focused { save() } }
        // The document may write the text in another way, or take it back.
        .onChange(of: field.text) { value = field.text }
        // Pulled down before the field was left.
        .onDisappear {
            if ready { studio.model.changeLater(.fillText(field: at, text: value), refused: refused) }
        }
    }

    /// Text that was refused is never sent, not even when the sheet goes away.
    private var ready: Bool { value != field.text && (issue == nil || checked != value) }

    private func save() {
        guard ready else { return }
        studio.change(.fillText(field: at, text: value))
    }
}

extension FieldIssue {
    fileprivate var words: Word {
        switch self {
        case .readOnly: .issueReadOnly
        case .date: .issueDate
        case .number: .issueNumber
        case .digits: .issueDigits
        case .letter: .issueLetter
        case .tooLong: .issueTooLong
        }
    }
}
