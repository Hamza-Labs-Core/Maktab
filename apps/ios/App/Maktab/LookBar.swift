import MaktabKit
import MaktabMobile
import SwiftUI

/// The look of one paragraph. Bold and its like change the chosen letters, or all of them when
/// none is chosen.
struct LookBar: View {
    /// What makes the bar read the paragraph again.
    private struct Seen: Equatable {
        let chosen: NSRange
        let changes: Int
    }

    let editor: Editor
    let paragraph: UInt32
    @State private var look: TextLook?
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    private var first: UInt32 { UInt32(editor.chosen.lowerBound) }
    private var last: UInt32 { UInt32(editor.chosen.upperBound) }

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 2) {
                if let look { tools(look) }
            }
            .padding(.horizontal, 12)
        }
        .frame(height: 48)
        .task(id: Seen(chosen: editor.chosen, changes: editor.model.changes)) {
            // While a word is typed the core has another text. The look stays as it was.
            if let now = try? await editor.model.look(block: paragraph, start: first, end: last) { look = now }
        }
    }

    @ViewBuilder
    private func tools(_ look: TextLook) -> some View {
        style("bold", .bold, .bold, look.bold)
        style("italic", .italic, .italic, look.italic)
        style("underline", .underline, .underline, look.underline)
        style("strikethrough", .strikethrough, .strikethrough, look.strikethrough)
        Menu {
            ForEach(0..<7) { level in
                Button(level == 0 ? words(.bodyText) : words(.headingLevel, level)) {
                    editor.change(.setHeading(block: paragraph, level: UInt8(level)))
                }
                .disabled(level == Int(look.heading))
            }
        } label: {
            Image(systemName: "textformat.size").frame(width: 44, height: 44).foregroundStyle(palette.text)
        }
        .accessibilityLabel(words(.textKind))
        // The start of a line is the side where its paragraph is read from.
        align(look.rtl ? "text.alignright" : "text.alignleft", .alignStart, .start, look)
        align("text.aligncenter", .alignCenter, .center, look)
        align(look.rtl ? "text.alignleft" : "text.alignright", .alignEnd, .end, look)
        align("text.justify", .alignJustify, .justify, look)
        list("list.bullet", .bulletedList, .bulleted, look)
        list("list.number", .numberedList, .numbered, look)
        ToolButton(icon: "arrow.left", name: .textRtl, on: look.rtl) { editor.change(.directText(block: paragraph, rtl: true)) }
        ToolButton(icon: "arrow.right", name: .textLtr, on: !look.rtl) { editor.change(.directText(block: paragraph, rtl: false)) }
    }

    private func style(_ icon: String, _ name: Word, _ style: TextStyle, _ on: Bool) -> some View {
        ToolButton(icon: icon, name: name, on: on) {
            editor.change(.styleText(block: paragraph, startUtf16: first, endUtf16: last, style: style, on: !on))
        }
    }

    private func align(_ icon: String, _ name: Word, _ side: TextAlign, _ look: TextLook) -> some View {
        ToolButton(icon: icon, name: name, on: look.align == side) {
            editor.change(.alignText(block: paragraph, align: side))
        }
    }

    private func list(_ icon: String, _ name: Word, _ kind: TextList, _ look: TextLook) -> some View {
        ToolButton(icon: icon, name: name, on: look.list == kind) {
            editor.change(.listText(block: paragraph, list: look.list == kind ? .plain : kind))
        }
    }
}
