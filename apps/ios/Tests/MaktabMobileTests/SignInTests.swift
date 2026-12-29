import CryptoKit
import Foundation
import MaktabMobile
import os
import XCTest
@testable import MaktabKit

@MainActor
private final class FakeBrowser: SignInBrowser {
    var opened: [URL] = []

    /// The person closes it.
    func open(_ page: URL, until redirect: URL) async throws -> URL {
        opened.append(page)
        XCTAssertEqual(redirect.absoluteString, "https://me.maktab.hamzalabs.dev/app/auth/callback")
        throw MobileError.Cancelled
    }
}

final class SignInTests: CoreTestCase {
    private func answer(_ status: Int, _ body: String = "") -> SignIn.Sender {
        { request in
            // Accounts of Saudi Arabia speak to their own region and to nobody else.
            XCTAssertEqual(request.url?.host(), "me.maktab.hamzalabs.dev")
            XCTAssertEqual(request.httpMethod, "POST")
            let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
            return (Data(body.utf8), response)
        }
    }

    @MainActor
    func testARegionThatIsNotOpenSaysSo() async {
        let signIn = SignIn(core: core, send: answer(503))
        let browser = FakeBrowser()
        await signIn.begin(region: "me-ksa", organisation: "hamza-labs", browser: browser)
        XCTAssertEqual(signIn.state, .closed)
        XCTAssertEqual(browser.opened, [])
    }

    @MainActor
    func testWithoutAConnectionNothingIsTriedElsewhere() async {
        let tried = OSAllocatedUnfairLock(initialState: [String]())
        let signIn = SignIn(core: core) { request in
            tried.withLock { $0.append(request.url?.host() ?? "") }
            throw URLError(.notConnectedToInternet)
        }
        await signIn.begin(region: "me-ksa", organisation: "hamza-labs", browser: FakeBrowser())
        XCTAssertEqual(signIn.state, .offline)
        XCTAssertEqual(tried.withLock { $0 }, ["me.maktab.hamzalabs.dev"])
    }

    @MainActor
    func testClosingTheBrowserEndsTheAttempt() async {
        let start = """
        {"tx":"0b0f3a52-64f3-4a43-9f3f-5a4a7f1f0001","authorization_url":"https://auth.hamzalabs.dev/authorize?x=1",\
        "expires_at":\(unixNow() + 300),"iss_required":true}
        """
        let signIn = SignIn(core: core, send: answer(200, start))
        let browser = FakeBrowser()
        await signIn.begin(region: "me-ksa", organisation: "hamza-labs", browser: browser)
        XCTAssertEqual(browser.opened.map(\.absoluteString), ["https://auth.hamzalabs.dev/authorize?x=1"])
        XCTAssertEqual(signIn.state, .cancelled)
    }

    @MainActor
    func testAPageOfSomebodyElseIsNeverOpened() async {
        let start = """
        {"tx":"0b0f3a52-64f3-4a43-9f3f-5a4a7f1f0001","authorization_url":"https://auth.example/authorize",\
        "expires_at":\(unixNow() + 300),"iss_required":true}
        """
        let signIn = SignIn(core: core, send: answer(200, start))
        let browser = FakeBrowser()
        await signIn.begin(region: "me-ksa", organisation: "hamza-labs", browser: browser)
        XCTAssertEqual(browser.opened, [])
        XCTAssertEqual(signIn.state, .closed)
    }

    func testAProofIsSignedByTheKeyThatItNames() throws {
        let key = P256.Signing.PrivateKey()
        let proof = try ProofKey.prove(
            "https://me.maktab.hamzalabs.dev/api/auth/exchange",
            nonce: "n-1",
            point: key.publicKey.x963Representation
        ) { try key.signature(for: $0).derRepresentation }
        let parts = proof.split(separator: ".").map(String.init)
        XCTAssertEqual(parts.count, 3)
        let head = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bytes(parts[0])) as? [String: Any])
        XCTAssertEqual(head["typ"] as? String, "dpop+jwt")
        let body = try XCTUnwrap(JSONSerialization.jsonObject(with: Self.bytes(parts[1])) as? [String: Any])
        XCTAssertEqual(body["nonce"] as? String, "n-1")
        XCTAssertEqual(body["htm"] as? String, "POST")
        let signature = try P256.Signing.ECDSASignature(rawRepresentation: Self.bytes(parts[2]))
        XCTAssertTrue(key.publicKey.isValidSignature(signature, for: Data("\(parts[0]).\(parts[1])".utf8)))
    }

    private static func bytes(_ text: String) -> Data {
        let plain = text.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        return Data(base64Encoded: plain + String(repeating: "=", count: (4 - plain.count % 4) % 4)) ?? Data()
    }
}
