import MaktabKit
import SwiftUI

/// A button that is an icon. Its name is for a long press, a pointer and VoiceOver.
struct ToolButton: View {
    let icon: String
    let name: Word
    var on = false
    let action: () -> Void
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    var body: some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 19, weight: .medium))
                .frame(width: 44, height: 44)
                .foregroundStyle(on ? palette.onFill : palette.text)
                .background(on ? palette.fill : .clear, in: .rect(cornerRadius: 12))
                .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(words(name))
        .accessibilityAddTraits(on ? .isSelected : [])
        .accessibilityIdentifier(name.rawValue)
        .accessibilityShowsLargeContentViewer { Label(words(name), systemImage: icon) }
        .help(words(name))
    }
}

/// The bar above a screen. It turns round with the language, unlike the paper.
struct TopBar<Leading: View, Trailing: View>: View {
    @ViewBuilder let leading: Leading
    @ViewBuilder let trailing: Trailing

    var body: some View {
        HStack(spacing: 4) {
            leading
            Spacer(minLength: 8)
            trailing
        }
        .padding(.horizontal, 8)
        .frame(minHeight: 52)
    }
}

/// A line at the lower edge that goes away by itself.
private struct Notes: ViewModifier {
    @Binding var note: String?
    @Environment(\.palette) private var palette

    func body(content: Content) -> some View {
        content.overlay(alignment: .bottom) {
            if let note {
                Text(note)
                    .font(.callout)
                    .foregroundStyle(palette.ground)
                    .padding(.horizontal, 18)
                    .padding(.vertical, 12)
                    .background(palette.text, in: .rect(cornerRadius: 14))
                    .padding(.horizontal, 16)
                    .padding(.bottom, 72)
                    .accessibilityIdentifier("note")
                    .transition(.opacity)
                    .task(id: note) {
                        AccessibilityNotification.Announcement(note).post()
                        try? await Task.sleep(for: .seconds(5))
                        if !Task.isCancelled { self.note = nil }
                    }
            }
        }
        .animation(.easeOut(duration: 0.2), value: note)
    }
}

extension View {
    func notes(_ note: Binding<String?>) -> some View { modifier(Notes(note: note)) }
}
