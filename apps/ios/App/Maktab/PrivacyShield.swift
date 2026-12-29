import MaktabKit
import UIKit

/// Covers the app before the system takes the picture for the list of open apps, and while
/// the device is locked. It has a window of its own, so sheets are covered too.
@MainActor
final class PrivacyShield: NSObject {
    private let settings: AppSettings
    private var cover: UIWindow?

    init(settings: AppSettings) {
        self.settings = settings
        super.init()
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(hide), name: UIScene.willDeactivateNotification, object: nil)
        center.addObserver(self, selector: #selector(show), name: UIScene.didActivateNotification, object: nil)
    }

    @objc private func hide(_ note: Notification) {
        guard settings.coverContent, cover == nil, let scene = note.object as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.windowLevel = .alert + 1
        window.rootViewController = Cover()
        window.overrideUserInterfaceStyle = scene.keyWindow?.traitCollection.userInterfaceStyle ?? .unspecified
        window.isHidden = false
        cover = window
    }

    @objc private func show() {
        cover?.isHidden = true
        cover = nil
    }

    private final class Cover: UIViewController {
        override func viewDidLoad() {
            super.viewDidLoad()
            view.backgroundColor = UIColor { $0.userInterfaceStyle == .dark ? UIColor(hex: 0x181617) : UIColor(hex: 0xFAF8F5) }
            view.accessibilityIdentifier = "cover"
            let mark = UIImageView(image: UIImage(named: "mark-maktab"))
            mark.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(mark)
            NSLayoutConstraint.activate([
                mark.centerXAnchor.constraint(equalTo: view.centerXAnchor),
                mark.centerYAnchor.constraint(equalTo: view.centerYAnchor),
                mark.widthAnchor.constraint(equalToConstant: 72),
                mark.heightAnchor.constraint(equalToConstant: 72),
            ])
        }
    }
}

extension UIColor {
    convenience init(hex: UInt32) {
        let part = Pen.parts(hex)
        self.init(red: part[0], green: part[1], blue: part[2], alpha: 1)
    }
}
