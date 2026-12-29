import XCTest

/// The real app with the real core on a simulator. The pictures are kept by CI.
@MainActor
final class AppTests: XCTestCase {
    private let engines = ["docx", "xlsx", "pptx", "pdf", "drawio"]

    override func setUp() async throws { continueAfterFailure = false }

    private func start(_ language: String, _ look: String) -> XCUIApplication {
        let app = XCUIApplication()
        // The same names that the settings are stored under.
        app.launchArguments = ["-language", language, "-appearance", look]
        app.launchEnvironment["MAKTAB_UI_MEMORY"] = "1"
        app.launch()
        if app.buttons["back"].waitForExistence(timeout: 2) { app.buttons["back"].tap() }
        XCTAssertTrue(app.buttons["sample-docx"].waitForExistence(timeout: 30))
        return app
    }

    @discardableResult
    private func keep(_ name: String) -> UIImage {
        let shot = XCUIScreen.main.screenshot()
        let picture = XCTAttachment(screenshot: shot)
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
        return shot.image
    }

    private func open(_ engine: String, in app: XCUIApplication) {
        let card = app.buttons["sample-\(engine)"]
        for _ in 0..<6 where !card.isHittable { app.swipeUp(velocity: .slow) }
        card.tap()
        XCTAssertTrue(app.images["paper"].waitForExistence(timeout: 30))
    }

    /// Wait until the paper has more than an empty page.
    private func drawn(_ engine: String) {
        let end = Date.now + 40
        while colours(XCUIScreen.main.screenshot().image) <= 20 {
            guard Date.now < end else { return XCTFail("\(engine) is empty") }
            Thread.sleep(forTimeInterval: 0.3)
        }
        // The rest of the tiles.
        Thread.sleep(forTimeInterval: 1.5)
    }

    /// How many colours there are in the middle half of the screen.
    private func colours(_ picture: UIImage) -> Int {
        guard let image = picture.cgImage else { return 0 }
        let (width, height) = (image.width / 5, image.height / 5)
        var pixels = [UInt32](repeating: 0, count: width * height)
        pixels.withUnsafeMutableBytes { target in
            let context = CGContext(
                data: target.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
            )
            context?.interpolationQuality = .none
            context?.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        }
        return Set(pixels[(width * height / 4)..<(width * height * 3 / 4)]).count
    }

    private func openAll(_ language: String, _ look: String) {
        let app = start(language, look)
        keep("home-\(language)")
        for engine in engines {
            open(engine, in: app)
            drawn(engine)
            keep("\(engine)-\(language)")
            #if targetEnvironment(simulator)
            // Read the app's footprint while the page is visible. The test runner is a separate process.
            let value = app.images["paper"].value as? String
            let bytes = value.flatMap { UInt64($0) } ?? 0
            let measurement = XCTAttachment(string: String(bytes))
            measurement.name = "memory-\(engine)-\(language)-\(bytes)"
            measurement.lifetime = .keepAlways
            add(measurement)
            XCTAssertGreaterThan(bytes, 0)
            XCTAssertLessThanOrEqual(bytes, 180 * 1024 * 1024)
            #endif
            app.buttons["back"].tap()
            XCTAssertTrue(app.buttons["settings"].waitForExistence(timeout: 10))
        }
    }

    func testEverySampleOpensInEnglish() { openAll("en", "light") }
    func testEverySampleOpensInArabic() { openAll("ar", "dark") }

    func testArabicTextIsEditedAndKept() {
        let app = start("ar", "light")
        open("docx", in: app)
        drawn("docx")
        app.buttons["edit"].tap()
        let block = app.buttons["block"].firstMatch
        XCTAssertTrue(block.waitForExistence(timeout: 20))
        // The sheet is turned round like the screen below it: the name on the right.
        XCTAssertGreaterThan(app.staticTexts["اختر فقرة أو خلية"].frame.midX, app.buttons["close"].frame.midX)
        keep("edit-blocks-ar")
        block.tap()
        let editor = app.textViews["editor"]
        XCTAssertTrue(editor.waitForExistence(timeout: 10))
        editor.tap()
        editor.typeText("مرحبًا 😀 ")
        keep("editor-ar")
        app.buttons["close"].tap()
        XCTAssertTrue(block.waitForExistence(timeout: 10))
        app.buttons["close"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["saved"].waitForExistence(timeout: 10))
        drawn("docx")
        keep("edited-ar")
    }

    func testAPenWritesAndTheStrokeIsKept() {
        let app = start("en", "light")
        open("pdf", in: app)
        drawn("pdf")
        app.buttons["pen"].tap()
        let paper = app.images["paper"]
        let from = paper.coordinate(withNormalizedOffset: CGVector(dx: 0.2, dy: 0.5))
        let to = paper.coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.6))
        from.press(forDuration: 0.05, thenDragTo: to)
        XCTAssertTrue(app.buttons["undo"].waitForExistence(timeout: 10))
        keep("pen-en")
        app.buttons["undo"].tap()
        XCTAssertTrue(app.buttons["undo"].waitForNonExistence(timeout: 10))
        app.buttons["pen"].tap()
        paper.pinch(withScale: 2, velocity: 2)
        paper.swipeUp()
        drawn("pdf")
        keep("zoomed-en")
        app.buttons["signatures"].tap()
        XCTAssertTrue(app.buttons["close"].waitForExistence(timeout: 10))
        keep("signatures-en")
    }

    func testTheLanguageTurnsTheScreenRound() {
        let app = start("en", "light")
        let gear = app.buttons["settings"]
        XCTAssertGreaterThan(gear.frame.midX, app.frame.midX)
        app.buttons["language"].tap()
        XCTAssertTrue(app.staticTexts["مكتب"].waitForExistence(timeout: 10))
        XCTAssertLessThan(gear.frame.midX, app.frame.midX)
        gear.tap()
        XCTAssertTrue(app.buttons["close"].waitForExistence(timeout: 10))
        keep("settings-ar")
    }

    func testDocumentsAreCoveredWhenTheAppIsNotInFront() {
        let app = start("en", "light")
        open("pdf", in: app)
        drawn("pdf")
        XCUIDevice.shared.press(.home)
        app.activate()
        // It comes back to the same place, without the cover.
        XCTAssertTrue(app.images["paper"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.otherElements["cover"].exists)
        drawn("pdf")
        // What the list of open apps shows cannot be read here, only looked at.
        let bottom = XCUIApplication(bundleIdentifier: "com.apple.springboard").coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.999))
        let middle = XCUIApplication(bundleIdentifier: "com.apple.springboard").coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        bottom.press(forDuration: 0.1, thenDragTo: middle, withVelocity: .slow, thenHoldForDuration: 1)
        keep("open-apps")
    }
}
