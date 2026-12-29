import Foundation
import MaktabMobile
import XCTest
@testable import MaktabKit

final class WordsTests: XCTestCase {
    func testEveryTextIsThereInBothLanguages() throws {
        for language in Language.allCases {
            let file = try XCTUnwrap(Words.bundle(language)?.path(forResource: "Localizable", ofType: "strings"))
            let table = try XCTUnwrap(NSDictionary(contentsOfFile: file) as? [String: String])
            XCTAssertEqual(Set(table.keys), Set(Word.allCases.map(\.rawValue)), language.rawValue)
            for (key, text) in table where language == .arabic {
                XCTAssertTrue(text.unicodeScalars.contains { (0x600...0x6FF).contains($0.value) }, key)
            }
        }
        for word in Word.allCases {
            let english = Words.bundle(.english)?.localizedString(forKey: word.rawValue, value: nil, table: nil) ?? ""
            let arabic = Words.bundle(.arabic)?.localizedString(forKey: word.rawValue, value: nil, table: nil) ?? ""
            // The same numbers have a place in both.
            for hole in ["%1$ld", "%2$ld"] { XCTAssertEqual(english.contains(hole), arabic.contains(hole), word.rawValue) }
            XCTAssertEqual(english.filter { $0 == "%" }.count, arabic.filter { $0 == "%" }.count, word.rawValue)
        }
    }

    func testNumbersFollowTheLanguage() {
        XCTAssertEqual(Words(.english)(.pageCount, 2, 14), "2 of 14")
        XCTAssertNotEqual(Words(.arabic)(.pageCount, 2, 14), Words(.english)(.pageCount, 2, 14))
        XCTAssertFalse(Words(.arabic)(.pageCount, 2, 14).contains("%"))
    }

    func testEveryFailureHasItsWords() {
        let codes: [FailureCode] = [
            .unsupported, .permissionLost, .budgetExceeded, .partial, .stale, .cancelled, .keyLocked, .offline, .internal,
        ]
        for language in Language.allCases {
            for code in codes { XCTAssertGreaterThan(Words(language)(code).count, 10) }
        }
        XCTAssertEqual(FailureCode(MobileError.KeyLocked), .keyLocked)
        XCTAssertEqual(FailureCode(CocoaError(.fileNoSuchFile)), .internal)
    }

    @MainActor
    func testChoicesAreRemembered() throws {
        let name = UUID().uuidString
        let stored = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { stored.removePersistentDomain(forName: name) }
        let first = AppSettings(stored)
        XCTAssertTrue(first.coverContent)
        XCTAssertEqual(first.region, "me-ksa")
        first.language = .arabic
        first.appearance = .dark
        first.coverContent = false
        let second = AppSettings(stored)
        XCTAssertEqual(second.language, .arabic)
        XCTAssertTrue(second.language.rtl)
        XCTAssertEqual(second.appearance, .dark)
        XCTAssertFalse(second.coverContent)
    }

    func testTheLanguageOfTheDeviceIsTheFirstOneThatTheAppSpeaks() {
        XCTAssertEqual(Language.ofDevice(["fr-FR", "ar-SA", "en-GB"]), .arabic)
        XCTAssertEqual(Language.ofDevice(["fr-FR"]), .english)
    }
}
