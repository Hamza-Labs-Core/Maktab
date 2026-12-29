import MaktabKit
import MaktabMobile
import SwiftUI

/// The state of all signatures together, as the core names it in both languages.
struct SignatureBadge: View {
    let summary: SignatureSummary
    let action: () -> Void
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    var body: some View {
        let (ground, ink) = palette.badge(summary.state)
        Button(action: action) {
            HStack(spacing: 6) {
                Image(systemName: summary.state.icon)
                Text(words.language.rtl ? summary.labelAr : summary.labelEn).lineLimit(1)
            }
            .font(.subheadline.weight(.medium))
            .foregroundStyle(ink)
            .padding(.horizontal, 12)
            .frame(minHeight: 36)
            .background(ground, in: .rect(cornerRadius: 10))
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("signatures")
    }
}

struct SignView: View {
    let model: ViewerModel
    let region: String
    @State private var note: String?
    @State private var working = false
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 0) {
            TopBar {
                Text(words(.signatures)).font(.title3.weight(.semibold)).padding(.leading, 12).accessibilityAddTraits(.isHeader)
            } trailing: {
                ToolButton(icon: "xmark", name: .close) { dismiss() }
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if let summary = model.signatures {
                        Text(words(summary.state.detail))
                        ForEach(Array(summary.signatures.enumerated()), id: \.offset) { index, one in card(index, one) }
                    }
                    Divider().overlay(palette.line)
                    let local = model.shared?.envelope_id == nil
                    Text(local ? (words.language.rtl ? "فحص التوقيع على الجهاز" : "Device self-check") : words(.approveTitle)).font(.headline)
                    if local { Text(words(.approveDetail)).foregroundStyle(palette.soft) }
                    Button { Task { await approve() } } label: {
                        Text(local ? words(.approveAction) : words(.approvePrompt))
                    }
                    .buttonStyle(Filled())
                    .disabled(working)
                    if let note { Text(note).accessibilityIdentifier("approval") }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.bottom, 24)
            }
        }
        .background(palette.ground)
    }

    private func card(_ index: Int, _ one: SignatureVerdict) -> some View {
        let (ground, ink) = palette.badge(one.state)
        return VStack(alignment: .leading, spacing: 4) {
            Text(words(.signRevision, index + 1)).font(.headline)
            Text(words(one.state.detail))
            if one.timestamp { Text(words(.signTimestamp)) }
            Text(words(one.coversWholeDocument ? .signCovers : .signCoversPart))
        }
        .foregroundStyle(ink)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .background(ground, in: .rect(cornerRadius: 14))
    }

    private func approve() async {
        guard ApprovalKey.available else {
            note = words(.approveUnavailable)
            return
        }
        working = true
        defer { working = false }
        let reason = words(.approvePrompt)
        do {
            try await model.tryApproval(region: region) { try await ApprovalKey.sign($0, reason: reason) }
            note = model.shared?.envelope_id == nil ? words(.approveDone) : (words.language.rtl ? "تم استلام الموافقة" : "Approval received")
        } catch {
            let code = FailureCode(error)
            note = code == .cancelled ? nil : words(code)
        }
    }
}

extension SignatureState {
    fileprivate var icon: String {
        switch self {
        case .verified: "checkmark.seal.fill"
        case .signed: "seal"
        case .modified: "exclamationmark.triangle.fill"
        case .unavailable: "questionmark.circle"
        case .unsigned: "signature"
        }
    }

    fileprivate var detail: Word {
        switch self {
        case .verified: .signVerifiedDetail
        case .signed: .signSignedDetail
        case .modified: .signModifiedDetail
        case .unavailable: .signUnavailableDetail
        case .unsigned: .signNone
        }
    }
}
