import AuthenticationServices
import MaktabKit
import MaktabMobile
import os

/// The browser sheet of the system, which shows the address and shares nothing with the app
/// but the one address it ends with.
@MainActor
final class SystemBrowser: NSObject, SignInBrowser, ASWebAuthenticationPresentationContextProviding {
    private var session: ASWebAuthenticationSession?

    func open(_ page: URL, until redirect: URL) async throws -> URL {
        guard let host = redirect.host() else { throw MobileError.Internal }
        defer { session = nil }
        return try await withCheckedThrowingContinuation { waiting in
            let answer = Once(waiting)
            // The system answers on a thread of its choice.
            let next = ASWebAuthenticationSession(url: page, callback: .https(host: host, path: redirect.path())) { @Sendable url, error in
                if let url {
                    answer.give(.success(url))
                } else {
                    let closed = (error as? ASWebAuthenticationSessionError)?.code == .canceledLogin
                    answer.give(.failure(closed ? MobileError.Cancelled : MobileError.Unsupported))
                }
            }
            next.presentationContextProvider = self
            session = next
            if !next.start() { answer.give(.failure(MobileError.Unsupported)) }
        }
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return scenes.compactMap(\.keyWindow).first ?? ASPresentationAnchor()
    }
}

/// Answers once. A session that does not start may or may not call back as well.
private final class Once: Sendable {
    private let waiting: OSAllocatedUnfairLock<CheckedContinuation<URL, any Error>?>

    init(_ waiting: CheckedContinuation<URL, any Error>) {
        self.waiting = OSAllocatedUnfairLock(initialState: waiting)
    }

    func give(_ answer: Result<URL, any Error>) {
        let first = waiting.withLock { waiting in
            defer { waiting = nil }
            return waiting
        }
        first?.resume(with: answer)
    }
}
