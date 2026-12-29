import InboxKit
import MaktabKit
import MaktabMobile
import SwiftUI

struct HomeView: View {
    @Bindable var model: AppModel
    @State private var choosing = false
    @State private var scanning = false
    @State private var settings = false
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    var body: some View {
        VStack(spacing: 0) {
            TopBar {
                Image("mark-maktab").resizable().frame(width: 32, height: 32).padding(.leading, 8).accessibilityHidden(true)
                Text(words(.appName)).font(.title3.weight(.semibold)).padding(.leading, 8).accessibilityAddTraits(.isHeader)
            } trailing: {
                ToolButton(icon: "globe", name: .language) { model.settings.language = model.settings.language.other }
                ToolButton(icon: "gearshape", name: .settings) { settings = true }
            }
            ScrollView {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 300), spacing: 12)], spacing: 12) {
                    ActionCard(icon: "folder", title: .openFile, detail: .openFileDetail, first: true) { choosing = true }
                    ActionCard(icon: "doc.viewfinder", title: .scan, detail: .scanDetail, first: false) {
                        if PaperCamera.available { scanning = true } else { model.note = words(.errorNoCamera) }
                    }
                }
                if model.busy {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(words(.opening)).font(.callout)
                        ProgressView().progressViewStyle(.linear)
                    }
                    .padding(.top, 16)
                }
                if !model.inbox.isEmpty {
                    Heading(.inbox)
                    grid {
                        ForEach(model.inbox) { item in
                            InboxCard(item: item, name: model.name(of: item)) { model.open(item) } remove: {
                                Task { await model.remove(item) }
                            }
                        }
                    }
                }
                VStack(alignment: .leading, spacing: 12) {
                    let ar = words.language.rtl
                    Text(ar ? "الحساب والمستندات المشتركة" : "Account & Shared Documents").font(.headline)
                    if model.signIn.signedIn {
                        HStack {
                            Button(ar ? "تحديث" : "Refresh") { Task { await model.signIn.reload() } }
                            Button(ar ? "تسجيل الخروج" : "Sign out") { Task { await model.signIn.logout() } }
                        }
                        ForEach([true, false], id: \.self) { owned in
                            Text(owned ? (ar ? "شاركتها أنا" : "Shared by me") : (ar ? "تمت مشاركتها معي" : "Shared with me"))
                            ForEach(model.signIn.documents.filter { $0.owned == owned }) { item in
                                Button(item.title) { model.openShared(item) }
                            }
                        }
                    } else {
                        Button(words(.signIn)) { settings = true }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, 16)
                .task(id: model.signIn.signedIn) { await model.signIn.reload() }
                Heading(.samples)
                grid {
                    ForEach(model.samples, id: \.engine) { sample in SampleCard(sample: sample) { model.open(sample) } }
                }
            }
            .contentMargins(.horizontal, 16, for: .scrollContent)
            .contentMargins(.vertical, 8, for: .scrollContent)
        }
        .background(palette.ground)
        .notes($model.note)
        .sheet(isPresented: $choosing) {
            FilePicker { file in
                choosing = false
                if let file { model.open(file) }
            }
            .ignoresSafeArea()
        }
        .fullScreenCover(isPresented: $scanning) {
            PaperCamera { scan in
                scanning = false
                if let scan, scan.pageCount > 0 { model.open(scan) }
            }
            .ignoresSafeArea()
        }
        .sheet(isPresented: $settings) {
            SettingsView(model: model)
                .dressed(model.settings)
                .preferredColorScheme(model.settings.appearance.scheme)
        }
    }

    private func grid(@ViewBuilder _ content: () -> some View) -> some View {
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 300), spacing: 12)], spacing: 12, content: content)
    }
}

private struct Heading: View {
    let name: Word
    @Environment(\.words) private var words

    init(_ name: Word) { self.name = name }

    var body: some View {
        Text(words(name))
            .font(.headline)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.top, 20)
            .padding(.leading, 4)
            .accessibilityAddTraits(.isHeader)
    }
}

private struct ActionCard: View {
    let icon: String
    let title: Word
    let detail: Word
    let first: Bool
    let action: () -> Void
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette

    var body: some View {
        Button(action: action) {
            HStack(spacing: 16) {
                Image(systemName: icon).font(.system(size: 24, weight: .medium)).frame(width: 32)
                VStack(alignment: .leading, spacing: 2) {
                    Text(words(title)).font(.headline)
                    Text(words(detail)).font(.subheadline)
                }
                .multilineTextAlignment(.leading)
                Spacer(minLength: 0)
            }
            .padding(20)
            .foregroundStyle(first ? palette.onFill : palette.text)
            .background(first ? palette.fill : palette.raised, in: .rect(cornerRadius: 20))
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(title.rawValue)
    }
}

private struct SampleCard: View {
    let sample: SampleDocument
    let action: () -> Void
    @Environment(\.palette) private var palette

    var body: some View {
        Button(action: action) {
            HStack(spacing: 16) {
                Image(sample.engine.mark).resizable().frame(width: 44, height: 44)
                VStack(alignment: .leading, spacing: 2) {
                    Text(sample.title).font(.headline).lineLimit(1)
                    Text(sample.detail).font(.subheadline).foregroundStyle(palette.soft)
                }
                Spacer(minLength: 0)
            }
            .padding(16)
            .background(palette.card, in: .rect(cornerRadius: 14))
            .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(palette.line))
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("sample-\(sample.engine.fileExtension)")
    }
}

private struct InboxCard: View {
    let item: ShareManifest
    let name: String
    let action: () -> Void
    let remove: () -> Void
    @Environment(\.palette) private var palette
    @Environment(\.locale) private var locale

    private var icon: String {
        switch item.kind {
        case .pdf, .office: "doc.text"
        case .diagram: "point.3.connected.trianglepath.dotted"
        case .image: "photo"
        case .other: "doc"
        }
    }

    var body: some View {
        HStack(spacing: 0) {
            Button(action: action) {
                HStack(spacing: 16) {
                    Image(systemName: icon).font(.system(size: 22, weight: .medium)).frame(width: 32).foregroundStyle(palette.accent)
                    VStack(alignment: .leading, spacing: 2) {
                        Text(name).font(.headline)
                        Text(detail).font(.subheadline).foregroundStyle(palette.soft)
                    }
                    Spacer(minLength: 0)
                }
                .padding(.leading, 16)
                .padding(.vertical, 14)
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            ToolButton(icon: "trash", name: .inboxRemove, action: remove).padding(.trailing, 8)
        }
        .background(palette.card, in: .rect(cornerRadius: 14))
        .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(palette.line))
    }

    private var detail: String {
        let size = Int64(clamping: item.plainBytes).formatted(.byteCount(style: .file).locale(locale))
        let when = Date(timeIntervalSince1970: TimeInterval(item.createdUnix))
            .formatted(Date.FormatStyle(date: .abbreviated, time: .shortened, locale: locale))
        return "\(size) · \(when)"
    }
}
