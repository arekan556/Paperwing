import Foundation
import XCTest

final class StorageTests: XCTestCase {
    private var root: URL!
    private var source: URL!

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        source = try XCTUnwrap(URL(string: "https://cdn.example.org/book.pdf?token=abc"))
    }

    override func tearDownWithError() throws {
        if let root { try FileManager.default.removeItem(at: root) }
    }

    func testDraftsAreReadOnlyUntilIndividuallyAcknowledged() throws {
        let directory = root.appendingPathComponent("drafts")
        let share = DraftBox(directory: directory)
        let safari = DraftBox(directory: directory)
        let first = try share.save([source, source], from: .share)
        XCTAssertEqual(first.links.count, 1)
        XCTAssertEqual(try safari.read(), [first])
        XCTAssertEqual(try share.read(), [first])
        let second = try safari.save([source], from: .safari)
        try share.remove(first.id)
        try share.remove(first.id)
        XCTAssertEqual(try share.read(), [second])
    }

    func testUntrustedDraftsCannotBypassValidationOrHideGoodOnes() throws {
        let box = DraftBox(directory: root)
        let good = try box.save([source], from: .safari)
        let invalid = try XCTUnwrap(URL(string: "http://example.org/f"))
        XCTAssertThrowsError(try box.save([invalid], from: .share))
        let forged = Draft(source: .share, links: [invalid])
        let forgedPath = root.appendingPathComponent(forged.id.uuidString + ".json")
        try JSONEncoder().encode(forged).write(to: forgedPath)
        let oversized = root.appendingPathComponent(UUID().uuidString + ".json")
        try Data(repeating: 0, count: 200_000).write(to: oversized)
        let wrongName = root.appendingPathComponent(UUID().uuidString + ".json")
        try JSONEncoder().encode(good).write(to: wrongName)
        XCTAssertEqual(try box.read(), [good])
    }

    func testJournalSurvivesReloadAndRejectsTraversal() throws {
        let journal = DownloadJournal(location: root.appendingPathComponent("state/journal.json"))
        XCTAssertEqual(try journal.read(), [])
        var record = DownloadRecord(source: source, taskIdentifier: 23)
        record.bytes = 11
        record.expected = 20
        try journal.write([record])
        XCTAssertEqual(try journal.read(), [record])
        record.savedName = "../secret"
        try journal.write([record])
        XCTAssertThrowsError(try journal.read())
    }

    func testCorruptEntriesCannotFillDraftBox() throws {
        let box = DraftBox(directory: root)
        for _ in 0..<DraftBox.capacity {
            try Data("invalid".utf8).write(to: root.appendingPathComponent(UUID().uuidString + ".json"))
        }
        let good = try box.save([source], from: .share)
        XCTAssertEqual(try box.read(), [good])
    }

    func testDamagedJournalIsArchivedBeforeNewTransfersCanWrite() throws {
        let journal = DownloadJournal(location: root.appendingPathComponent("journal.json"))
        let raw = Data("not json".utf8)
        try raw.write(to: journal.location)
        let result = try journal.restore()
        let archive = try XCTUnwrap(result.archive)
        XCTAssertTrue(result.records.isEmpty)
        XCTAssertEqual(try Data(contentsOf: archive), raw)
        try journal.write([DownloadRecord(source: source, taskIdentifier: 10)])
        XCTAssertEqual(try journal.read().count, 1)
        XCTAssertEqual(try Data(contentsOf: archive), raw)
    }

    func testFullDraftBoxPreservesExistingDraftsAndAllowsSpaceToBeReused() throws {
        let box = DraftBox(directory: root)
        let before = try (0..<DraftBox.capacity).map { _ in try box.save([source], from: .safari) }
        XCTAssertThrowsError(try box.save([source], from: .route))
        XCTAssertEqual(Set(try box.read().map(\.id)), Set(before.map(\.id)))
        try box.remove(before[0].id)
        XCTAssertNoThrow(try box.save([source], from: .share))
        XCTAssertEqual(try box.read().count, DraftBox.capacity)
    }

    func testCancelledAttemptCannotFinishAfterRetry() throws {
        var first = DownloadRecord(source: source, taskIdentifier: 7)
        let description = first.attempt.uuidString
        XCTAssertTrue(first.accepts(description: description, identifier: 7, original: source))
        XCTAssertTrue(first.accepts(description: nil, identifier: 7, original: source))
        XCTAssertFalse(first.accepts(description: nil, identifier: 8, original: source))
        first.state = .cancelled
        XCTAssertFalse(first.accepts(description: description, identifier: 7, original: source))
        let retry = DownloadRecord(source: source, taskIdentifier: 8, id: first.id)
        XCTAssertFalse(retry.accepts(description: description, identifier: 7, original: source))
        XCTAssertTrue(retry.accepts(description: retry.attempt.uuidString, identifier: 8, original: source))
    }

    func testUnknownAndCappedProgress() {
        var record = DownloadRecord(source: source, taskIdentifier: 2)
        XCTAssertNil(record.progress)
        record.expected = 4
        record.bytes = 1
        XCTAssertEqual(record.progress, 0.25)
        record.bytes = 5
        XCTAssertEqual(record.progress, 1)
    }

    private func save(_ raw: Data, status: Int = 200, type: String = "application/octet-stream",
                      headers: [String: String] = [:], url: URL? = nil) throws -> URL {
        var fields = ["Content-Type": type, "Content-Length": String(raw.count),
                      "Content-Disposition": "attachment; filename=\"book.pdf\""]
        fields.merge(headers) { _, new in new }
        let http = try XCTUnwrap(HTTPURLResponse(url: url ?? source, statusCode: status,
                                                httpVersion: "HTTP/1.1", headerFields: fields))
        let temp = root.appendingPathComponent(UUID().uuidString)
        try raw.write(to: temp)
        defer { try? FileManager.default.removeItem(at: temp) }
        return try DownloadFiles(directory: root.appendingPathComponent("files")).save(temporary: temp, response: http)
    }

    func testResponseValidationPrecedesFileMove() throws {
        let body = Data("hello".utf8)
        XCTAssertThrowsError(try save(body, status: 404)) { XCTAssertEqual($0 as? DownloadIssue, .http(404)) }
        XCTAssertThrowsError(try save(body, status: 204))
        XCTAssertThrowsError(try save(body, status: 206))
        XCTAssertThrowsError(try save(body, headers: ["Content-Range": "bytes 0-4/42"]))
        XCTAssertThrowsError(try save(body, headers: ["Content-Length": "40"]))
        let insecure = try XCTUnwrap(URL(string: "http://example.org/file"))
        XCTAssertThrowsError(try save(body, url: insecure))
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.appendingPathComponent("files").path))
    }

    func testRejectsLoginPagesDespiteMisleadingExtensionOrMIME() throws {
        XCTAssertThrowsError(try save(Data("hello".utf8), type: "text/html; charset=UTF-8"))
        XCTAssertThrowsError(try save(Data("hello".utf8), type: "application/xhtml+xml"))
        for html in ["\u{feff} \n<!-- redirect --> <!DoCtYpE html>\n<html>", "<HTML lang='zh'>", "<head>", "<body>"] {
            XCTAssertThrowsError(try save(Data(html.utf8))) { XCTAssertEqual($0 as? DownloadIssue, .webPage) }
        }
        let utf16 = try XCTUnwrap("<html>".data(using: .utf16))
        XCTAssertThrowsError(try save(utf16))
    }

    func testDuplicateNamesPreserveBothFilesAndNeverEscape() throws {
        let first = try save(Data("A".utf8))
        let second = try save(Data("B".utf8))
        XCTAssertNotEqual(first.lastPathComponent, second.lastPathComponent)
        XCTAssertEqual(try Data(contentsOf: first), Data("A".utf8))
        XCTAssertEqual(try Data(contentsOf: second), Data("B".utf8))
        let files = DownloadFiles(directory: first.deletingLastPathComponent())
        XCTAssertNil(files.existing("../book.pdf"))
        XCTAssertNotNil(files.existing(second.lastPathComponent))
        let link = files.directory.appendingPathComponent("linked.pdf")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: first)
        XCTAssertNil(files.existing(link.lastPathComponent))
    }

    func testNamesRemoveControlsAndPreserveExtensionWhenTruncated() {
        let raw = "../..\\可疑:\u{202e}" + String(repeating: "纸", count: 200) + ".zip"
        let clean = DownloadFiles.safeName(raw)
        XCTAssertTrue(DownloadFiles.validLeaf(clean))
        XCTAssertFalse(clean.contains("\u{202e}"))
        XCTAssertTrue(clean.hasSuffix(".zip"))
        XCTAssertLessThanOrEqual(clean.utf8.count, 180)
        XCTAssertEqual(DownloadFiles.safeName("..."), "下载文件")
    }
}
