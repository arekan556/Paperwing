import Foundation
import XCTest

final class LinkPolicyTests: XCTestCase {
    private let file = "https://downloads.example.org/video.mp4"

    func testDeduplicatesWithoutChangingSignedQueryOrOrder() throws {
        let signed = "?a=x%2Fy&sig=A+B%3D"
        let links = try LinkPolicy.batch([
            "HTTPS://DOWNLOADS.example.org:443/video.mp4\(signed)#preview",
            file + signed, file + "?a=other", file + signed + "#again"
        ])
        XCTAssertEqual(links.map(\.absoluteString), [file + signed, file + "?a=other"])
        XCTAssertEqual(try LinkPolicy.normalize("https://example.org").absoluteString, "https://example.org/")
    }

    func testRejectsUnsafeAndMalformedURLs() {
        let bad = [
            "", "https://", "https:///file", "https://:443/file", "ftp://example.org/a",
            "http://example.org/", "file:///tmp/a", "data:text/plain,test", "javascript:alert(1)",
            "https://a@host.example/a", "https://a:b@example.org/a", "https://@example.org/",
            "https://a%40b.example/a", "https://host.example:0", "https://host.example:65536",
            "https://host.example:/", "https://host.example:-1", "https://-bad.example",
            "https://example..com/a", "https://999.1.1.1/", "https://good.test\\@evil.test",
            "https://example.org/a%xy", "https://example.org/%", "https://example.org/a b",
            "https://example.org/\nfile", "https://example.org/\u{202e}gnp.exe",
            "https://example.org/f%0d%0A", "https://example.org/file%00.txt"
        ]
        for raw in bad {
            XCTAssertThrowsError(try LinkPolicy.normalize(raw), "Unexpectedly accepted \(raw)")
        }
    }

    func testTextCanContainTitlesAndDifferentLines() throws {
        let text = "素材清单\n\(file)  \(file)#fragment\n原图：https://img.example.org/photo.png。"
        XCTAssertEqual(try LinkPolicy.fromText(text).map(\.absoluteString),
                       [file, "https://img.example.org/photo.png"])
        XCTAssertThrowsError(try LinkPolicy.fromText("没有链接"))
        XCTAssertThrowsError(try LinkPolicy.fromText(file + "\nhttp://plain.example.org/f"))
    }

    func testBoundsApplyBeforeDeduplication() throws {
        let max = file + String(repeating: "x", count: LinkPolicy.maxLinkBytes - file.utf8.count)
        XCTAssertEqual(try LinkPolicy.normalize(max).absoluteString, max)
        XCTAssertThrowsError(try LinkPolicy.normalize(max + "x"))
        XCTAssertThrowsError(try LinkPolicy.fromText(String(repeating: "纸", count: 22_000)))
        XCTAssertThrowsError(try LinkPolicy.batch(Array(repeating: max, count: 17)))
        XCTAssertThrowsError(try LinkPolicy.batch(Array(repeating: file, count: 101)))
        XCTAssertThrowsError(try LinkPolicy.batch([]))
    }

    func testNativeMessageAcceptsOnlyDraftOperations() throws {
        let good: [String: Any] = ["op": "draft", "urls": [file, file]]
        XCTAssertEqual(try LinkPolicy.fromNativeMessage(good).count, 1)
        XCTAssertThrowsError(try LinkPolicy.fromNativeMessage(nil))
        XCTAssertThrowsError(try LinkPolicy.fromNativeMessage(["op": "start", "urls": [file]] as [String: Any]))
        XCTAssertThrowsError(try LinkPolicy.fromNativeMessage(["op": "draft", "urls": [1]] as [String: Any]))
        XCTAssertThrowsError(try LinkPolicy.fromNativeMessage(["op": "draft", "urls": [file, "http://test"]] as [String: Any]))
        XCTAssertThrowsError(try LinkPolicy.fromNativeMessage(["op": "draft", "urls": [file], "start": true] as [String: Any]))
    }

    func testSafariRejectsPrivateAuthoritiesCredentialsAndUnrecognizedQueryValues() throws {
        let bad = [
            "https://127.0.0.1/a.pdf", "https://[::1]/a.pdf", "https://0x7f.0x0.0x0.0x1/a.pdf",
            "https://files/a.pdf", "https://host.home/a.pdf", "https://host.local/a.pdf",
            "https://host.internal/a.pdf", "https://example.org./a.pdf", "https://example.org/a%5Cb.pdf",
            file + "?token=abc", file + "?dl=1&DL=0", file + "?raw=2", file + "?filename=../x.zip",
            file + "?version=1.2&", file + "?file=x.pdf&filename=y.pdf", file + "?v=2&&dl=1",
            file + "?filename=.hidden.png", file + "?download=1&raw=1&dl=0&v=1&version=2&lang=zh"
        ]
        for item in bad {
            XCTAssertThrowsError(try LinkPolicy.safariBatch([file, item]), "Unexpectedly accepted \(item)")
        }
        XCTAssertEqual(try LinkPolicy.fromText(file + "?token=abc").count, 1)
        XCTAssertThrowsError(try LinkPolicy.safariBatch(Array(repeating: file, count: 21)))
        XCTAssertEqual(try LinkPolicy.safariBatch(Array(repeating: file, count: 20)).count, 1)
    }

    func testSafariAcceptsPublicFlagsAndDisplaysNonDefaultPort() throws {
        let urls = try LinkPolicy.safariBatch([
            "https://files.example.org:8443/content?filename=Book+2.pdf&v=1.2.3&lang=zh-Hans",
            file + "?download=1&raw=false&dl=true", file + "?file=archive.zip.001"
        ])
        XCTAssertEqual(urls.map(\.displayAuthority), ["files.example.org:8443", "downloads.example.org", "downloads.example.org"])
    }

    func testRepeatedEncodedRouteParametersDecodeExactlyOnce() throws {
        let raw = "paperwing://add?url=https%3A%2F%2Fone.test%2Ff%3Fv%3Dx%252Fy%26b%3DA%2BB" +
            "&url=https%3A%2F%2Ftwo.test%2Fz"
        let url = try XCTUnwrap(URL(string: raw))
        let links = try LinkPolicy.fromRoute(url)
        XCTAssertEqual(links.map(\.absoluteString), ["https://one.test/f?v=x%2Fy&b=A+B", "https://two.test/z"])
    }

    func testRouteLimitsAndUnexpectedFields() throws {
        let argument = "url=https%3A%2F%2Fexample.org%2Ffile"
        func route(_ count: Int) throws -> URL {
            try XCTUnwrap(URL(string: "paperwing://add?" + Array(repeating: argument, count: count).joined(separator: "&")))
        }
        XCTAssertEqual(try LinkPolicy.fromRoute(route(20)).count, 1)
        XCTAssertThrowsError(try LinkPolicy.fromRoute(route(21)))
        for raw in [
            "paperwing://add", "paperwing://add?url", "paperwing://add?url=",
            "paperwing://start?\(argument)", "paperwing://add/path?\(argument)",
            "paperwing://a@add?\(argument)", "paperwing://add:443?\(argument)",
            "paperwing://add?\(argument)&go=1", "paperwing://add?\(argument)#x",
            "paperwing://add?url=http%3A%2F%2Fexample.org", "https://add?\(argument)"
        ] {
            let url = try XCTUnwrap(URL(string: raw))
            XCTAssertThrowsError(try LinkPolicy.fromRoute(url), "Unexpectedly accepted \(raw)")
        }
    }

    func testRouteLimitAppliesToEntireEncodedURI() throws {
        let prefix = "paperwing://add?url=https%3A%2F%2Fexample.org%2F"
        let payload = String(repeating: "%41", count: 3_000)
        let raw = prefix + payload + String(repeating: "&url=https%3A%2F%2Fexample.org%2F" + payload, count: 7)
        XCTAssertGreaterThan(raw.utf8.count, LinkPolicy.maxBatchBytes)
        let url = try XCTUnwrap(URL(string: raw))
        XCTAssertThrowsError(try LinkPolicy.fromRoute(url))
    }
}
