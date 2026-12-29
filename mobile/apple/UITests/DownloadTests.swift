import XCTest

final class DownloadTests: XCTestCase {
    // Exercise the stock UI in a new simulator. No URL stubs, profile imports,
    // embedded credentials or launch arguments that bypass confirmation.
    override func setUpWithError() throws {
        continueAfterFailure = false
    }

    func testDuplicateReviewAndLocalDownload() throws {
        #if targetEnvironment(simulator)
        let app = XCUIApplication()
        app.launch()
        let create = app.buttons["download.new"].firstMatch
        XCTAssertTrue(create.waitForExistence(timeout: 20))
        create.tap()
        let editor = app.textViews["draft.input"].firstMatch
        XCTAssertTrue(editor.waitForExistence(timeout: 8))
        editor.tap()
        let url = "https://arekan556.github.io/Paperwing/assets/Paperwing-film.mp4"
        editor.typeText(url + "\n" + url)
        let done = app.buttons["完成"].firstMatch
        if done.waitForExistence(timeout: 3), done.isHittable { done.tap() }
        let parse = app.buttons["draft.parse"].firstMatch
        XCTAssertTrue(parse.waitForExistence(timeout: 5))
        parse.tap()
        let start = app.buttons["draft.start"].firstMatch
        XCTAssertTrue(start.waitForExistence(timeout: 8))
        XCTAssertTrue(start.label.contains("1"), "Duplicate URLs should produce one selected file")
        app.buttons["取消全选"].firstMatch.tap()
        XCTAssertFalse(start.isEnabled)
        app.buttons["全选"].firstMatch.tap()
        XCTAssertTrue(start.isEnabled)
        start.tap()
        let open = app.buttons["download.open"].firstMatch
        XCTAssertTrue(open.waitForExistence(timeout: 90), "Expected the downloaded file to be available")
        let completed = XCTAttachment(screenshot: app.screenshot())
        completed.name = "Completed download"
        completed.lifetime = .keepAlways
        add(completed)
        app.terminate()
        app.launch()
        XCTAssertTrue(open.waitForExistence(timeout: 15), "History should survive an app restart")
        #else
        throw XCTSkip("This end-to-end download uses only a disposable simulator")
        #endif
    }
}
