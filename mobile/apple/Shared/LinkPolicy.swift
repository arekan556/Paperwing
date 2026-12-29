import Foundation
import Darwin

enum ImportError: LocalizedError {
    case empty, invalid, tooLarge, tooMany, invalidRoute, unavailable, full

    var errorDescription: String? {
        switch self {
        case .empty: return "没有找到链接。请粘贴完整的 HTTPS 文件地址。"
        case .invalid: return "只接受格式正确、不包含用户名或密码的 HTTPS 链接。每条最多 4 KB。"
        case .tooLarge: return "这批链接超过 64 KB。请分批导入。"
        case .tooMany: return "一次最多导入 100 条链接。请分批导入。"
        case .invalidRoute: return "打开链接失败。请使用 paperwing://add，每次最多传入 20 个 url。"
        case .unavailable: return "无法访问共享草稿箱。请检查 App Group 签名，或在 Paperwing 中直接粘贴链接。"
        case .full: return "草稿箱已满。请先在 Paperwing 中处理已有草稿。"
        }
    }
}

enum LinkPolicy {
    static let maxLinkBytes = 4_096
    static let maxBatchBytes = 65_536
    static let maxCount = 100
    static let maxRouteCount = 20

    private static let prohibited = CharacterSet.whitespacesAndNewlines
        .union(.controlCharacters)
        .union(CharacterSet(charactersIn: "\\<>\"{}|^" + "\u{60}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}"))

    // Validate the original string before Foundation can repair a malformed escape or authority.
    static func normalize(_ raw: String) throws -> URL {
        guard raw.utf8.count <= maxLinkBytes,
              raw.prefix(8).lowercased() == "https://",
              raw.rangeOfCharacter(from: prohibited) == nil,
              raw.range(of: "(?i)%(?:(?![a-f0-9]{2})|0[0-9a-f]|1[0-9a-f]|7f)", options: .regularExpression) == nil else {
            throw ImportError.invalid
        }
        let authority = raw.dropFirst(8).prefix { !"/?#".contains($0) }
        guard !authority.isEmpty, !authority.contains("@"), !authority.contains("%"),
              !authority.hasSuffix(":"),
              var parts = URLComponents(string: raw),
              parts.scheme?.lowercased() == "https", parts.user == nil, parts.password == nil,
              let host = parts.host?.lowercased(), validHost(host) else { throw ImportError.invalid }

        let portSuffix = authority.hasPrefix("[")
            ? authority.drop(while: { $0 != "]" }).dropFirst()
            : authority.drop(while: { $0 != ":" })
        if !portSuffix.isEmpty {
            let port = portSuffix.dropFirst()
            guard portSuffix.first == ":", !port.isEmpty, port.allSatisfy({ $0.isASCII && $0.isNumber }),
                  let number = Int(port), (1...65_535).contains(number), parts.port == number else {
                throw ImportError.invalid
            }
            parts.port = number == 443 ? nil : number
        }

        parts.scheme = "https"
        parts.host = host
        parts.fragment = nil
        if parts.percentEncodedPath.isEmpty { parts.percentEncodedPath = "/" }
        guard let url = parts.url, url.utf8Length <= maxLinkBytes else { throw ImportError.invalid }
        return url
    }

    private static func validHost(_ host: String) -> Bool {
        if host.hasPrefix("["), host.hasSuffix("]") {
            let address = String(host.dropFirst().dropLast())
            var ipv6 = in6_addr()
            return address.withCString { inet_pton(AF_INET6, $0, &ipv6) } == 1
        }
        guard !host.isEmpty, host.utf8.count <= 253 else { return false }
        let dnsName = host.hasSuffix(".") ? host.dropLast() : host[...]
        if dnsName.allSatisfy({ $0.isNumber || $0 == "." }) {
            var ipv4 = in_addr()
            return String(dnsName).withCString { inet_pton(AF_INET, $0, &ipv4) } == 1
        }
        return dnsName.split(separator: ".", omittingEmptySubsequences: false).allSatisfy { label in
            !label.isEmpty && label.utf8.count <= 63 && label.first != "-" && label.last != "-" &&
            label.allSatisfy { $0.isLetter || $0.isNumber || $0 == "-" }
        }
    }

    static func batch(_ raw: [String]) throws -> [URL] {
        guard !raw.isEmpty else { throw ImportError.empty }
        guard raw.count <= maxCount else { throw ImportError.tooMany }
        var used = 0
        var encoded = 0
        var seen = Set<String>()
        var results = [URL]()
        for item in raw {
            used += item.utf8.count
            guard used <= maxBatchBytes else { throw ImportError.tooLarge }
            let url = try normalize(item)
            if seen.insert(url.absoluteString).inserted {
                encoded += url.utf8Length
                guard encoded <= maxBatchBytes else { throw ImportError.tooLarge }
                results.append(url)
            }
        }
        return results
    }

    static func fromText(_ text: String) throws -> [URL] {
        guard text.utf8.count <= maxBatchBytes else { throw ImportError.tooLarge }
        // Also accept a title followed by a URL from a system share sheet.
        let pattern = #"(?i)(?<![a-z0-9+./?#&@=:%-])[a-z][a-z0-9+.-]{0,31}://[^\s<>"“”《》，。；、]+"#
        let regex = try NSRegularExpression(pattern: pattern)
        let matches = regex.matches(in: text, range: NSRange(text.startIndex..., in: text))
        guard matches.count <= maxCount else { throw ImportError.tooMany }
        let raw = matches.compactMap { match in
            Range(match.range, in: text).map { String(text[$0]) }
        }
        return try batch(raw)
    }

    static func fromRoute(_ url: URL) throws -> [URL] {
        guard url.utf8Length <= maxBatchBytes,
              url.absoluteString.lowercased().hasPrefix("paperwing://add?"),
              let parts = URLComponents(url: url, resolvingAgainstBaseURL: false),
              parts.scheme?.lowercased() == "paperwing", parts.host?.lowercased() == "add",
              parts.user == nil, parts.password == nil, parts.port == nil, parts.path.isEmpty,
              parts.fragment == nil, let items = parts.queryItems,
              (1...maxRouteCount).contains(items.count),
              items.allSatisfy({ $0.name == "url" && $0.value != nil }) else {
            throw ImportError.invalidRoute
        }
        return try batch(items.compactMap(\.value))
    }

    static func fromNativeMessage(_ message: Any?) throws -> [URL] {
        guard let object = message as? [String: Any], object.count == 2,
              object["op"] as? String == "draft", let strings = object["urls"] as? [String] else {
            throw ImportError.invalid
        }
        return try batch(strings)
    }
}

fileprivate extension URL {
    var utf8Length: Int { absoluteString.utf8.count }
}
