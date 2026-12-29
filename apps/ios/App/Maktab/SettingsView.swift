import MaktabKit
import SwiftUI

struct SettingsView: View {
    let model: AppModel
    @State private var organisation = ""
    @State private var region = AppSettings.regions[0]
    @Environment(\.words) private var words
    @Environment(\.palette) private var palette
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        @Bindable var settings = model.settings
        VStack(spacing: 0) {
            TopBar {
                Text(words(.settings)).font(.title3.weight(.semibold)).padding(.leading, 12).accessibilityAddTraits(.isHeader)
            } trailing: {
                ToolButton(icon: "xmark", name: .close) { dismiss() }
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    title(.language)
                    // Each language is written in its own words, so everybody finds theirs.
                    Picker(words(.language), selection: $settings.language) {
                        Text(verbatim: "English").tag(Language.english)
                        Text(verbatim: "العربية").tag(Language.arabic)
                    }
                    title(.theme)
                    Picker(words(.theme), selection: $settings.appearance) {
                        Text(words(.themeSystem)).tag(Appearance.system)
                        Text(words(.themeLight)).tag(Appearance.light)
                        Text(words(.themeDark)).tag(Appearance.dark)
                    }
                    Toggle(isOn: $settings.coverContent) {
                        Text(words(.hideContent))
                        Text(words(.hideContentDetail)).font(.subheadline).foregroundStyle(palette.soft)
                    }
                    .padding(.top, 8)
                    title(.account)
                    account
                }
                .pickerStyle(.segmented)
                .padding(.horizontal, 20)
                .padding(.bottom, 24)
            }
        }
        .background(palette.ground)
        .onAppear { region = model.settings.region }
    }

    @ViewBuilder private var account: some View {
        Text(words(.region)).font(.subheadline)
        Picker(words(.region), selection: $region) {
            Text(words(.regionKsa)).tag("me-ksa")
            Text(words(.regionEu)).tag("eu")
            Text(words(.regionUs)).tag("us")
        }
        Text(words(.organisation)).font(.subheadline).padding(.top, 4).accessibilityHidden(true)
        TextField("", text: $organisation)
            .accessibilityLabel(words(.organisation))
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .keyboardType(.asciiCapable)
            .padding(12)
            .background(palette.raised, in: .rect(cornerRadius: 10))
        Button {
            let name = organisation.trimmingCharacters(in: .whitespaces).lowercased()
            Task {
                await model.signIn.begin(region: region, organisation: name, browser: model.browser)
                if model.signIn.signedIn { model.settings.region = region }
            }
        } label: {
            Text(words(.signIn)).frame(maxWidth: .infinity)
        }
        .buttonStyle(Filled())
        .padding(.top, 4)
        .disabled(organisation.trimmingCharacters(in: .whitespaces).isEmpty || model.signIn.state == .working)
        if let note { Text(words(note)).font(.callout) }
    }

    private var note: Word? {
        switch model.signIn.state {
        case .closed: .signInClosed
        case .cancelled: .signInCancelled
        case .offline: .errorOffline
        case .done: .signInDone
        case .none, .working: nil
        }
    }

    private func title(_ name: Word) -> some View {
        Text(words(name)).font(.headline).padding(.top, 12).accessibilityAddTraits(.isHeader)
    }
}
