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

    func restore() throws -> (records: [DownloadRecord], archive: URL?) {
        do {
            return (try read(), nil)
        } catch {
            // A temporary failure to unlock or read storage must never reset the task list.
            guard error is DecodingError || error is ImportError || error is DownloadIssue else { throw error }
            let archive = location.deletingLastPathComponent()
                .appendingPathComponent("Transfers-invalid-\(UUID().uuidString).json")
            try FileManager.default.moveItem(at: location, to: archive)
            return ([], archive)
        }
    }

    func read() throws -> [DownloadRecord] {
        guard FileManager.default.fileExists(atPath: location.path) else { return [] }
        let data = try Data(contentsOf: location)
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
