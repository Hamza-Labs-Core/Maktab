import MaktabKit
import SwiftUI

@main
struct MaktabApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup { RootView(model: model) }
    }
}

struct RootView: View {
    let model: AppModel
    @Environment(\.scenePhase) private var phase
    // Kept by the system for the next start, on this device: which document, and its name.
    @SceneStorage("place") private var place = ""
    @SceneStorage("title") private var title = ""

    var body: some View {
        ZStack {
            if let viewer = model.viewer {
                ViewerView(model: viewer, app: model).id(ObjectIdentifier(viewer))
            } else {
                HomeView(model: model)
            }
        }
        .dressed(model.settings)
        .preferredColorScheme(model.settings.appearance.scheme)
        .task(id: model.settings.language) { await model.loadSamples() }
        .task {
            // Forgotten first, so a document that cannot be opened is not tried at every start.
            let last = (place, title)
            (place, title) = ("", "")
            model.restore(place: last.0, title: last.1)
            await model.loadInbox()
        }
        .onChange(of: model.place) { (place, title) = (model.place, model.title) }
        .onOpenURL { if $0.isFileURL { model.open($0) } }
        .onChange(of: phase) {
            switch phase {
            case .active: Task { await model.loadInbox() }
            case .background: Task { await model.core.trim(.background) }
            default: break
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIApplication.didReceiveMemoryWarningNotification)) { _ in
            Task { await model.core.trim(.critical) }
        }
    }
}
