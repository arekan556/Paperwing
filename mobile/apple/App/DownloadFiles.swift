import Foundation

enum DownloadIssue: LocalizedError, Equatable {
    case response, http(Int), webPage, partial, storage, save, duplicate, missing, replaced, unverified, unavailable, interrupted

    var errorDescription: String? {
        switch self {
        case .response: return "最终地址或服务器响应无效，请检查 HTTPS 链接。"
        case .http(let code): return "服务器返回 HTTP \(code)，请检查地址和访问权限。"
        case .webPage: return "服务器返回了网页。请使用文件直链，或检查链接是否已过期。"
        case .partial: return "服务器只返回了部分内容，请检查链接后重试。"
        case .storage: return "无法保存下载记录。请检查设备空间和文件访问权限。"
        case .save: return "无法保存文件。请检查设备空间后重试。"
        case .duplicate: return "所选链接已在下载中。"
        case .missing: return "在「文件」中没有找到此文件，可能已被移动或删除。"
        case .replaced: return "原文件已更改或被替换。请在「文件」中核对当前内容，或重新下载。"
        case .unverified: return "旧记录无法确认文件身份。请在「文件」中核对，或重新下载。"
        case .unavailable: return "文件暂时无法访问，请解锁设备后重试。"
        case .interrupted: return "系统已停止这次传输，点「重试」重新下载。"
        }
    }
}

struct DownloadFiles {
    let directory: URL

    struct Identity: Codable, Equatable {
        let number: UInt64
        let created: Date
        let modified: Date
        let size: Int64
    }

    struct Metadata: Codable {
        let name: String
        let length: UInt64?
    }

    static func validLeaf(_ name: String) -> Bool {
        !name.isEmpty && !name.hasPrefix(".") && !name.contains("/") && !name.contains("\\") &&
            !name.contains(":") && name.rangeOfCharacter(from: .controlCharacters) == nil &&
            name.utf8.count <= 255
    }

    static func safeName(_ proposed: String?) -> String {
        let forbidden = CharacterSet.controlCharacters
            .union(CharacterSet(charactersIn: "/\\:*?\"<>|\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}"))
        let trim = CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "."))
        let cleaned = (proposed ?? "").components(separatedBy: forbidden)
            .joined(separator: "_").trimmingCharacters(in: trim)
        guard !cleaned.isEmpty else { return "下载文件" }
        guard cleaned.utf8.count > 180 else { return cleaned }
        let ext = (cleaned as NSString).pathExtension
        let suffix = !ext.isEmpty && ext.utf8.count <= 24 ? "." + ext : ""
        let base = String(cleaned.dropLast(suffix.count))
        var stem = ""
        for character in base {
            if stem.utf8.count + character.utf8.count + suffix.utf8.count > 180 { break }
            stem.append(character)
        }
        return (stem.isEmpty ? "下载文件" : stem) + suffix
    }

    private static func isHTML(_ data: Data) -> Bool {
        let decoded: String
        if data.starts(with: [0xfe, 0xff]) || data.starts(with: [0xff, 0xfe]) {
            decoded = String(data: data, encoding: .utf16) ?? ""
        } else {
            decoded = String(decoding: data, as: UTF8.self)
        }
        let trim = CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "\u{feff}"))
        var text = decoded.lowercased().trimmingCharacters(in: trim)
        while text.hasPrefix("<!--") || text.hasPrefix("<?xml") {
            guard let end = text.range(of: text.hasPrefix("<!--") ? "-->" : "?>") else { break }
            text = String(text[end.upperBound...]).trimmingCharacters(in: trim)
        }
        return text.range(of: #"^<(?:!doctype\s+html|html|head|body|title|meta|script)(?:\s|/?>|$)"#,
                          options: .regularExpression) != nil
    }

    static func metadata(_ response: URLResponse?) throws -> Metadata {
        guard let http = response as? HTTPURLResponse, let url = http.url,
              (try? LinkPolicy.normalize(url.absoluteString)) != nil else { throw DownloadIssue.response }
        guard (200...299).contains(http.statusCode), http.statusCode != 204, http.statusCode != 205 else {
            throw DownloadIssue.http(http.statusCode)
        }
        guard http.statusCode != 206, http.value(forHTTPHeaderField: "Content-Range") == nil else {
            throw DownloadIssue.partial
        }
        let mime = http.mimeType?.lowercased() ?? ""
        guard mime != "text/html", mime != "application/xhtml+xml" else { throw DownloadIssue.webPage }
        var length: UInt64?
        if let header = http.value(forHTTPHeaderField: "Content-Length"),
           http.value(forHTTPHeaderField: "Content-Encoding") == nil {
            guard let value = UInt64(header.trimmingCharacters(in: .whitespaces)) else { throw DownloadIssue.partial }
            length = value
        }
        return Metadata(name: safeName(http.suggestedFilename ?? http.url?.lastPathComponent), length: length)
    }

    private static func validate(_ metadata: Metadata, body: URL) throws {
        guard validLeaf(metadata.name) else { throw DownloadIssue.save }
        let file = try FileHandle(forReadingFrom: body)
        defer { try? file.close() }
        let prefix = try file.read(upToCount: 8_192) ?? Data()
        guard !isHTML(prefix) else { throw DownloadIssue.webPage }
        if let declared = metadata.length {
            let count = try file.seekToEnd()
            guard count == declared else { throw DownloadIssue.partial }
        }
    }

    // attributesOfItem does not follow a final symlink. Do not equate a permission error with deletion.
    static func identity(at url: URL) throws -> Identity {
        let attributes: [FileAttributeKey: Any]
        do {
            attributes = try FileManager.default.attributesOfItem(atPath: url.path)
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile || error.code == .fileNoSuchFile {
            throw DownloadIssue.missing
        }
        guard attributes[.type] as? FileAttributeType == .typeRegular else { throw DownloadIssue.replaced }
        guard let number = attributes[.systemFileNumber] as? NSNumber,
              let created = attributes[.creationDate] as? Date,
              let modified = attributes[.modificationDate] as? Date,
              let size = attributes[.size] as? NSNumber else { throw DownloadIssue.unavailable }
        return Identity(number: number.uint64Value, created: created, modified: modified, size: size.int64Value)
    }

    func verified(_ record: DownloadRecord) throws -> URL {
        guard record.state == .finished, let name = record.savedName, Self.validLeaf(name) else {
            throw DownloadIssue.missing
        }
        guard let expected = record.savedIdentity else { throw DownloadIssue.unverified }
        let url = directory.appendingPathComponent(name)
        guard try Self.identity(at: url) == expected else { throw DownloadIssue.replaced }
        return url
    }

    // Pin a verified inode under a private name for the lifetime of the preview or share sheet.
    // A replacement in Files after the tap cannot change what the system opens.
    func export(_ record: DownloadRecord) throws -> DownloadExport {
        let source = try verified(record)
        let manager = FileManager.default
        let folder = manager.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try manager.createDirectory(at: folder, withIntermediateDirectories: false)
        let target = folder.appendingPathComponent(source.lastPathComponent)
        do {
            try manager.linkItem(at: source, to: target)
            guard try Self.identity(at: target) == record.savedIdentity else { throw DownloadIssue.replaced }
            return DownloadExport(url: target)
        } catch {
            try? manager.removeItem(at: folder)
            throw error
        }
    }

    // URLSession deletes the temporary download as soon as the delegate returns.
    func save(temporary: URL, response: URLResponse?) throws -> URL {
        try save(temporary: temporary, metadata: Self.metadata(response))
    }

    func save(temporary: URL, metadata: Metadata) throws -> URL {
        try Self.validate(metadata, body: temporary)
        let name = metadata.name
        let ext = (name as NSString).pathExtension
        let suffix = ext.isEmpty ? "" : "." + ext
        let stem = String(name.dropLast(suffix.count))
        let manager = FileManager.default
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        for index in 0...1_000 {
            let leaf = index == 0 ? name : "\(stem) (\(index + 1))\(suffix)"
            var target = directory.appendingPathComponent(leaf)
            if manager.fileExists(atPath: target.path) { continue }
            do {
                try manager.moveItem(at: temporary, to: target)
            } catch let error as CocoaError where error.code == .fileWriteFileExists {
                continue
            }
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try? target.setResourceValues(values)
            return target
        }
        throw DownloadIssue.save
    }
}

final class DownloadExport: Identifiable {
    let url: URL

    fileprivate init(url: URL) { self.url = url }

    deinit {
        try? FileManager.default.removeItem(at: url.deletingLastPathComponent())
    }
}
