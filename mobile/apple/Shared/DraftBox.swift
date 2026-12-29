import Foundation

struct Draft: Identifiable, Codable, Equatable {
    enum Source: String, Codable {
        case share = "系统分享"
        case safari = "Safari"
        case route = "外部链接"
        case paste = "粘贴"
    }

    let id: UUID
    let createdAt: Date
    let source: Source
    let links: [URL]

    init(source: Source, links: [URL], id: UUID = UUID(), createdAt: Date = Date()) {
        self.id = id
        self.createdAt = createdAt
        self.source = source
        self.links = links
    }
}

// A file per draft lets both extensions deliver links while the app is reviewing an older batch.
// Reading never acknowledges a draft. Only a confirmed download or an explicit discard removes it.
struct DraftBox {
    let directory: URL
    static let capacity = 32
    private static let maxFileBytes = LinkPolicy.maxBatchBytes * 2 + 4_096

    static func shared() throws -> DraftBox {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "PaperwingAppGroup") as? String,
              group.hasPrefix("group."), let folder = FileManager.default
                .containerURL(forSecurityApplicationGroupIdentifier: group) else {
            throw ImportError.unavailable
        }
        return DraftBox(directory: folder.appendingPathComponent("Drafts", isDirectory: true))
    }

    private func file(for id: UUID) -> URL {
        directory.appendingPathComponent(id.uuidString).appendingPathExtension("json")
    }

    private func validate(_ urls: [URL], from source: Draft.Source) throws -> [URL] {
        let raw = urls.map(\.absoluteString)
        if source == .safari { return try LinkPolicy.safariBatch(raw) }
        if source == .route, urls.count > LinkPolicy.maxRouteCount { throw ImportError.invalidRoute }
        return try LinkPolicy.batch(raw)
    }

    private func files() throws -> [URL] {
        let manager = FileManager.default
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        var folder = directory
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
        return try manager.contentsOfDirectory(at: directory,
                                               includingPropertiesForKeys: [.fileSizeKey, .isRegularFileKey],
                                               options: .skipsHiddenFiles)
            .filter { $0.pathExtension == "json" && UUID(uuidString: $0.deletingPathExtension().lastPathComponent) != nil }
    }

    @discardableResult
    func save(_ urls: [URL], from source: Draft.Source) throws -> Draft {
        let links = try validate(urls, from: source)
        // Unreadable, malformed or oversized files do not consume all available draft slots.
        if try files().count >= Self.capacity, try read().count >= Self.capacity { throw ImportError.full }
        let draft = Draft(source: source, links: links)
        let data = try JSONEncoder().encode(draft)
        guard data.count <= Self.maxFileBytes else { throw ImportError.tooLarge }
        try data.write(to: file(for: draft.id), options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
        return draft
    }

    func read() throws -> [Draft] {
        let decoder = JSONDecoder()
        let drafts = try files().compactMap { url -> Draft? in
            guard let values = try? url.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey, .isSymbolicLinkKey]),
                  values.isRegularFile == true, values.isSymbolicLink != true,
                  let size = values.fileSize, size <= Self.maxFileBytes,
                  let data = try? Data(contentsOf: url),
                  let draft = try? decoder.decode(Draft.self, from: data),
                  draft.id.uuidString == url.deletingPathExtension().lastPathComponent,
                  let links = try? validate(draft.links, from: draft.source), links == draft.links else {
                return nil
            }
            return draft
        }
        return drafts.sorted { $0.createdAt < $1.createdAt }
    }

    func remove(_ id: UUID) throws {
        let url = file(for: id)
        if FileManager.default.fileExists(atPath: url.path) {
            try FileManager.default.removeItem(at: url)
        }
    }
}
