import Foundation

enum DownloadIssue: LocalizedError, Equatable {
    case response, http(Int), webPage, partial, storage, save, duplicate, missing, interrupted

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
        case .interrupted: return "系统已停止这次传输，点「重试」重新下载。"
        }
    }
}

struct DownloadFiles {
    let directory: URL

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

    private static func validate(_ response: URLResponse?, body: URL) throws -> HTTPURLResponse {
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

        let file = try FileHandle(forReadingFrom: body)
        defer { try? file.close() }
        let prefix = try file.read(upToCount: 8_192) ?? Data()
        guard !isHTML(prefix) else { throw DownloadIssue.webPage }
        if let header = http.value(forHTTPHeaderField: "Content-Length"),
           http.value(forHTTPHeaderField: "Content-Encoding") == nil {
            let count = try file.seekToEnd()
            guard let declared = UInt64(header.trimmingCharacters(in: .whitespaces)),
                  count == declared else { throw DownloadIssue.partial }
        }
        return http
    }

    func existing(_ name: String?) -> URL? {
        guard let name, Self.validLeaf(name) else { return nil }
        let url = directory.appendingPathComponent(name)
        guard let attributes = try? FileManager.default.attributesOfItem(atPath: url.path),
              attributes[.type] as? FileAttributeType == .typeRegular else { return nil }
        return url
    }

    // URLSession deletes the temporary download as soon as the delegate returns.
    func save(temporary: URL, response: URLResponse?) throws -> URL {
        let http = try Self.validate(response, body: temporary)
        let name = Self.safeName(http.suggestedFilename ?? http.url?.lastPathComponent)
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
