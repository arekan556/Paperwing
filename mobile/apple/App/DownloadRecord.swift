import Foundation

struct DownloadRecord: Identifiable, Codable, Equatable {
    enum State: String, Codable {
        case running, finished, failed, cancelled, interrupted

        var title: String {
            switch self {
            case .running: return "下载中"
            case .finished: return "已完成"
            case .failed: return "下载失败"
            case .cancelled: return "已取消"
            case .interrupted: return "已中断"
            }
        }
    }

    let id: UUID
    let source: URL
    let created: Date
    var state: State
    let attempt: UUID
    let taskIdentifier: Int
    var bytes: Int64 = 0
    var expected: Int64?
    var savedName: String?
    var savedIdentity: DownloadFiles.Identity?
    var failure: String?

    init(source: URL, taskIdentifier: Int, id: UUID = UUID(), created: Date = Date()) {
        self.id = id
        self.source = source
        self.created = created
        self.taskIdentifier = taskIdentifier
        self.attempt = UUID()
        self.state = .running
    }

    var title: String {
        savedName ?? DownloadFiles.safeName(source.lastPathComponent)
    }

    var progress: Double? {
        guard let expected, expected > 0 else { return nil }
        return min(1, max(0, Double(bytes) / Double(expected)))
    }

    // A late callback from a cancelled attempt must never complete a retry.
    func accepts(description: String?, identifier: Int, original: URL?) -> Bool {
        guard state == .running || state == .interrupted else { return false }
        if let description { return description == attempt.uuidString }
        return identifier == taskIdentifier && original?.absoluteString == source.absoluteString
    }
}

struct DownloadJournal {
    let location: URL

    func restore(load: (URL) throws -> Data = { try Data(contentsOf: $0) }) throws
        -> (records: [DownloadRecord], archive: URL?) {
        do {
            return (try read(load: load), nil)
        } catch {
            // A temporary failure to unlock or read storage must never reset the task list.
            guard error is DecodingError || error is ImportError || error is DownloadIssue else { throw error }
            let archive = location.deletingLastPathComponent()
                .appendingPathComponent("Transfers-invalid-\(UUID().uuidString).json")
            try FileManager.default.moveItem(at: location, to: archive)
            return ([], archive)
        }
    }

    func read(load: (URL) throws -> Data = { try Data(contentsOf: $0) }) throws -> [DownloadRecord] {
        let data: Data
        do {
            data = try load(location)
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
            return []
        }
        let records = try JSONDecoder().decode([DownloadRecord].self, from: data)
        guard Set(records.map(\.id)).count == records.count,
              Set(records.map(\.attempt)).count == records.count else { throw DownloadIssue.storage }
        for record in records {
            _ = try LinkPolicy.normalize(record.source.absoluteString)
            if let file = record.savedName, !DownloadFiles.validLeaf(file) {
                throw DownloadIssue.storage
            }
        }
        return records
    }

    func write(_ records: [DownloadRecord]) throws {
        var directory = location.deletingLastPathComponent()
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try directory.setResourceValues(values)
        let data = try JSONEncoder().encode(records)
        try data.write(to: location, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }
}

// A background download can finish before the system unlocks Transfers.json.
// Keep its body out of Documents until we can match it to a confirmed attempt.
struct PendingDownloads {
    let directory: URL

    struct Receipt: Codable {
        let id: UUID
        let description: String?
        let identifier: Int
        let original: URL?
        let metadata: DownloadFiles.Metadata?
        let failure: String?

        func matches(_ record: DownloadRecord) -> Bool {
            record.accepts(description: description, identifier: identifier, original: original)
        }
    }

    private func file(_ id: UUID, _ ext: String) -> URL {
        directory.appendingPathComponent(id.uuidString).appendingPathExtension(ext)
    }

    func body(for receipt: Receipt) -> URL { file(receipt.id, "part") }

    func stage(description: String?, identifier: Int, original: URL?, temporary: URL?, response: URLResponse?,
               failure: String? = nil) throws {
        let manager = FileManager.default
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        var folder = directory
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
        var metadata: DownloadFiles.Metadata?
        var problem = failure
        if temporary != nil {
            do {
                metadata = try DownloadFiles.metadata(response)
            } catch {
                problem = (error as? DownloadIssue)?.localizedDescription ?? DownloadIssue.response.localizedDescription
            }
        }
        guard metadata != nil || problem != nil else { throw DownloadIssue.response }
        let receipt = Receipt(id: UUID(), description: description, identifier: identifier,
                              original: description == nil ? original : nil, metadata: metadata, failure: problem)
        let data = try JSONEncoder().encode(receipt)
        let receiptURL = file(receipt.id, "json")
        // Class B permits creating a protected receipt while the device is locked.
        try data.write(to: receiptURL, options: [.atomic, .completeFileProtectionUnlessOpen])
        if let temporary, metadata != nil {
            do {
                try manager.moveItem(at: temporary, to: body(for: receipt))
            } catch {
                try? manager.removeItem(at: receiptURL)
                throw error
            }
        }
    }

    func receipts() throws -> [Receipt] {
        let urls: [URL]
        do {
            urls = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile || error.code == .fileNoSuchFile {
            return []
        }
        let decoder = JSONDecoder()
        var pending: [Receipt] = []
        for url in urls where url.pathExtension == "json" {
            let data = try Data(contentsOf: url)
            guard let receipt = try? decoder.decode(Receipt.self, from: data),
                  receipt.id.uuidString == url.deletingPathExtension().lastPathComponent else { continue }
            pending.append(receipt)
        }
        return pending
    }

    func discard(_ receipt: Receipt) {
        try? FileManager.default.removeItem(at: body(for: receipt))
        try? FileManager.default.removeItem(at: file(receipt.id, "json"))
    }
}
