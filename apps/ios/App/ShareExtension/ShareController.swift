import InboxKit
import os
import UIKit
import UniformTypeIdentifiers

/// Takes files from other apps, seals them in the inbox and goes away. The app opens them.
/// The system ends an extension that needs much memory, so there is no engine in here.
final class ShareController: UIViewController {
    private let status = UILabel()
    private let progress = UIProgressView(progressViewStyle: .default)
    private let button = UIButton(configuration: .plain())
    private let stop = Stop()
    private var finished = false

    override func viewDidLoad() {
        super.viewDidLoad()
        build()
        show(String(localized: "receiving"), button: String(localized: "cancel"))
        Task { await receive() }
    }

    private func receive() async {
        let items = (extensionContext?.inputItems ?? []).compactMap { $0 as? NSExtensionItem }
        let providers = items.flatMap { $0.attachments ?? [] }
        guard !providers.isEmpty else { return end(String(localized: "unavailable")) }
        guard providers.count <= Inbox.maxItems else { return end(String(localized: "tooMany")) }
        do {
            let inbox = try Inbox.shared(createKey: false)
            var taken: [ShareManifest] = []
            do {
                // One after the other, so that there is one 64 KiB piece in the memory at a time.
                for (index, provider) in providers.enumerated() {
                    taken.append(try await take(provider, into: inbox))
                    progress.setProgress(Float(index + 1) / Float(providers.count), animated: true)
                }
                guard !stop.asked else { throw InboxError.cancelled }
                try inbox.publish(taken)
            } catch {
                taken.forEach(inbox.remove)
                throw error
            }
            end(String(localized: "done"))
        } catch {
            switch error as? InboxError {
            case .cancelled: break
            case .noKey: end(String(localized: "openFirst"))
            case .tooLarge: end(String(localized: "tooLarge"))
            case .unavailable, .damaged: end(String(localized: "unavailable"))
            case .storage, nil: end(String(localized: "storage"))
            }
        }
    }

    /// The file of the other app is only there while the callback runs, so it is copied in it.
    private func take(_ provider: NSItemProvider, into inbox: Inbox) async throws -> ShareManifest {
        let type = provider.registeredTypeIdentifiers.first { UTType($0)?.conforms(to: .data) == true }
        return try await withCheckedThrowingContinuation { [stop] waiting in
            _ = provider.loadFileRepresentation(forTypeIdentifier: type ?? UTType.data.identifier) { @Sendable file, _ in
                waiting.resume(with: Result {
                    guard let file else { throw InboxError.unavailable }
                    return try inbox.take(from: file) { stop.asked }
                })
            }
        }
    }

    private func end(_ text: String) {
        finished = true
        progress.isHidden = true
        show(text, button: String(localized: "close"))
        UIAccessibility.post(notification: .announcement, argument: text)
    }

    private func pressed() {
        if finished {
            extensionContext?.completeRequest(returningItems: nil)
        } else {
            stop.ask()
            extensionContext?.cancelRequest(withError: CocoaError(.userCancelled))
        }
    }

    // MARK: Look

    private func show(_ text: String, button name: String) {
        status.text = text
        button.configuration?.title = name
    }

    private func build() {
        view.backgroundColor = .clear
        let card = UIView()
        card.backgroundColor = Self.colour(light: 0xFAF8F5, dark: 0x181617)
        card.layer.cornerRadius = 20
        let name = UILabel()
        name.text = String(localized: "title")
        name.font = .preferredFont(forTextStyle: .headline)
        status.font = .preferredFont(forTextStyle: .body)
        for label in [name, status] {
            label.adjustsFontForContentSizeCategory = true
            label.numberOfLines = 0
            label.textAlignment = .natural
            label.textColor = Self.colour(light: 0x1F1B1A, dark: 0xF1EBE8)
        }
        let purple = Self.colour(light: 0x7C3AED, dark: 0xB79AF8)
        progress.progressTintColor = purple
        button.tintColor = purple
        button.contentHorizontalAlignment = .trailing
        button.addAction(UIAction { [weak self] _ in self?.pressed() }, for: .primaryActionTriggered)
        let stack = UIStackView(arrangedSubviews: [name, status, progress, button])
        stack.axis = .vertical
        stack.spacing = 14
        for part in [card, stack] { part.translatesAutoresizingMaskIntoConstraints = false }
        view.addSubview(card)
        card.addSubview(stack)
        let wide = card.widthAnchor.constraint(equalToConstant: 420)
        wide.priority = .defaultHigh
        NSLayoutConstraint.activate([
            card.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            card.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            card.leadingAnchor.constraint(greaterThanOrEqualTo: view.leadingAnchor, constant: 24),
            wide,
            stack.topAnchor.constraint(equalTo: card.topAnchor, constant: 22),
            stack.bottomAnchor.constraint(equalTo: card.bottomAnchor, constant: -12),
            stack.leadingAnchor.constraint(equalTo: card.leadingAnchor, constant: 22),
            stack.trailingAnchor.constraint(equalTo: card.trailingAnchor, constant: -22),
        ])
    }

    private static func colour(light: UInt32, dark: UInt32) -> UIColor {
        UIColor { look in
            let hex = look.userInterfaceStyle == .dark ? dark : light
            let part = [16, 8, 0].map { CGFloat(hex >> $0 & 0xFF) / 255 }
            return UIColor(red: part[0], green: part[1], blue: part[2], alpha: 1)
        }
    }
}

/// Whether the person cancelled. The copy asks for it on another thread.
private final class Stop: Sendable {
    private let state = OSAllocatedUnfairLock(initialState: false)
    var asked: Bool { state.withLock { $0 } }
    func ask() { state.withLock { $0 = true } }
}
