package app.paperwing.mobile;

import java.io.BufferedInputStream;
import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InterruptedIOException;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.List;
import java.util.Objects;

import static app.paperwing.mobile.Core.Connection;
import static app.paperwing.mobile.Core.Hold;
import static app.paperwing.mobile.Core.Reason;

/** Dependency-free host tests. Compile alongside Core.java and run CoreTest.main. */
public final class CoreTest {
    private static int checks;

    private static void expect(Object wanted, Object actual) {
        checks++;
        if (!Objects.equals(wanted, actual)) {
            throw new AssertionError("Expected [" + wanted + "], got [" + actual + "]");
        }
    }

    private static void rejected(Runnable action, String reason) {
        try {
            action.run();
            throw new AssertionError("Accepted " + reason);
        } catch (IllegalArgumentException expected) {
            checks++;
        }
    }

    private static void links() {
        Core.Link link = Core.parse("HTTPS://EXAMPLE.ORG:443/鸟%20+%20翼.pdf?q=a+b&x=1%262#part");
        expect("example.org", link.host);
        expect("鸟 + 翼.pdf", link.name);
        expect("https://example.org/%E9%B8%9F%20+%20%E7%BF%BC.pdf?q=a+b&x=1%262", link.url);
        expect("https://example.org:8443/", Core.parse("https://example.org:8443").url);
        expect("example.org:8443", Core.parse("https://example.org:8443").host);
        expect("https://example.org/?q=1", Core.parse("https://example.org?q=1").url);
        expect("https://example.org/a%2Fb.zip", Core.parse("https://example.org/a%2Fb.zip").url);
        for (String bad : new String[] {
                "", "http://x.test/x", "ftp://x.test/a", "file:///a", "content://x/a", "https:x",
                "https:///x", "https://user:pass@example.org/a", "https://@example.org/",
                "https://a%40b.test/", "https://a%2Fb.test/", "https://a.test:0/b",
                "https://a.test:/b", "https://a.test:65536/b", "https://a.test:abc/b",
                "https://a..test/", "https://-a.test/", "https://a.test\\@b.test/",
                "https://a.test/a b", "https://a.test/\r\na", "https://a.test/a%09b",
                "https://a.test/\u202Eexe.pdf", "https://a.test/x?value=%0a",
                "https://a.test/%00", "https://a.test/%F0%28%8C%28", "https://a.test/%",
                "https://a.test/\uD800", "https://a.test/a%7F", "https://a.test/a%EF%BB%BF",
                "https://a.test/a#%0D"
        }) {
            rejected(() -> Core.parse(bad), bad);
        }
    }

    private static void envelopes() {
        String prefix = "paperwing://add?";
        String first = "url=https%3A%2F%2Ffiles.test%2Fa%2520b.zip%3Fsig%3DX%2BY%26n%3D1";
        String second = "url=https%3a%2f%2fimg.test%2fc.jpg";
        List<Core.Link> links = Core.deepLinks(prefix + first + "&" + second);
        expect(2, links.size());
        expect("https://files.test/a%20b.zip?sig=X+Y&n=1", links.get(0).url);
        expect("https://img.test/c.jpg", links.get(1).url);
        expect("a b.zip", Core.deepLinks(prefix + first).get(0).name);
        StringBuilder many = new StringBuilder(prefix + second);
        for (int i = 1; i < 20; i++) many.append('&').append(second).append(i);
        expect(20, Core.deepLinks(many.toString()).size());
        rejected(() -> Core.deepLinks(many + "&" + first), "21 entries");
        for (String bad : new String[] {
                "paperwing://host?" + first, "paperwing://add/?" + first,
                "paperwing://user@add?" + first, "paperwing://add:443?" + first,
                "paperwing://add/path?" + first, "paperwing://add", "paperwing://add?",
                "paperwing://add?" + first + "#anything", "https://add?" + first,
                prefix + "URL=https%3A%2F%2Fx", prefix + first + "&next=1", prefix + first + "&",
                prefix + first + "&url=", prefix + first + "&url=http%3A%2F%2Fexample.org",
                prefix + "url=https://a.test/a", prefix + "url=https%3A%2F%2Fuser%40x.test%2F",
                prefix + "url=https%253A%252F%252Fx.test", prefix + first + "%0A",
                prefix + first + "%250A", prefix + first + "%", prefix + first + "%FF"
        }) {
            rejected(() -> Core.deepLinks(bad), bad);
        }
    }

    private static void snippets() {
        Core.Draft draft = Core.fromText("分享资料\nhttps://A.test/a#page=2\r\nhttps://a.test/a " +
                "https://b.test/file?sig=x+y\nhttp://bad.test/a\nhttps://a.test/%GG");
        expect(2, draft.links.size());
        expect("https://a.test/a", draft.links.get(0).url);
        expect("https://b.test/file?sig=x+y", draft.links.get(1).url);
        expect(1, draft.duplicates);
        expect(2, draft.invalid);
        expect(0, Core.fromText("http://a.test/?out=https://b.test/a").links.size());
        expect(0, Core.fromText("https://a.test/x\tz").links.size());
        expect(0, Core.fromText("   ").links.size());
        expect("https://a.test/x(a)", Core.fromText("资料：https://a.test/x(a)。").links.get(0).url);
        expect("https://a.test/download?sig=AB)", Core.fromText(
                "https://a.test/download?sig=AB)").links.get(0).url);
        expect("https://a.test/file(v2)", Core.fromText(
                "请下载 (https://a.test/file(v2))").links.get(0).url);
        expect("https://a.test/a+b?q=%26%3D", Core.fromText(
                "https://a.test/a+b?q=%26%3D").links.get(0).url);
        expect("https://example.org/path", Core.fromText(
                "下载页面：\nhttps://example.org/path").links.get(0).url);
        expect(0, Core.fromText("file:///temp/https://example.org/path").links.size());
        expect(0, Core.fromText("javascript:location=https://example.org/path").links.size());
        expect(0, Core.fromText("https://user@example.org/path").links.size());
        StringBuilder lines = new StringBuilder();
        for (int i = 0; i < 21; i++) lines.append("https://x.test/").append(i).append('\n');
        rejected(() -> Core.fromText(lines.toString()), "oversized batch");
        StringBuilder oversized = new StringBuilder();
        for (int i = 0; i < 65537; i++) oversized.append('a');
        rejected(() -> Core.fromText(oversized.toString()), "oversized text");
        rejected(() -> Core.parse("https://files.test/" + oversized.substring(0, 8192)), "long URL");
    }

    private static void filenames() {
        expect("download", Core.parse("https://a.test/?name=secret").name);
        expect("download", Core.parse("https://a.test/%2e%2e").name);
        expect("a_b_c.pdf", Core.parse("https://a.test/a%2Fb%5Cc.pdf").name);
        expect("_2f_data.zip", Core.parse("https://a.test/%252f%23data.zip").name);
        expect("file_name.txt", Core.safeName(". file:name.txt. "));
        expect("video (2).mp4", Core.variant("video.mp4", 2));
        expect("draft (12)", Core.variant("draft", 12));
        expect("Paperwing-film.mp4", Core.availableName("Paperwing-film.mp4", name -> false));
        expect("Paperwing-film (2).mp4", Core.availableName("Paperwing-film.mp4",
                "Paperwing-film.mp4"::equals));
        expect("Paperwing-film (3).mp4", Core.availableName("Paperwing-film.mp4",
                name -> "PAPERWING-FILM.MP4".equalsIgnoreCase(name)
                        || "Paperwing-film (2).mp4".equals(name)));
        expect("资料 (2)", Core.availableName("资料", "资料"::equals));
        StringBuilder longName = new StringBuilder();
        for (int i = 0; i < 120; i++) longName.append("📄");
        String bounded = Core.safeName(longName + ".pdf");
        expect(true, bounded.endsWith(".pdf"));
        expect(true, bounded.getBytes(StandardCharsets.UTF_8).length <= 180);
        expect(true, StandardCharsets.UTF_8.newEncoder().canEncode(bounded));
    }

    private static void webpages() {
        expect(true, Core.webpage("TEXT/HTML; charset=UTF-8", new byte[0], 0));
        expect(true, Core.webpage("application/xhtml+xml", new byte[0], 0));
        for (String body : new String[] {
                "<!DOCTYPE HTML PUBLIC 'x'>", "\uFEFF  <HTml lang='zh'>",
                "<!-- proxy -->\r\n<!-- 2 --> <html>", "<?xml version=\"1.0\"?> <html>",
                "<title>Please log in</title>", "<script>redirect()</script>", "<body>Oops"
        }) {
            byte[] utf8 = body.getBytes(StandardCharsets.UTF_8);
            byte[] wide = body.getBytes(StandardCharsets.UTF_16);
            expect(true, Core.webpage("application/octet-stream", utf8, utf8.length));
            expect(true, Core.webpage(null, wide, wide.length));
        }
        for (String body : new String[] {"PK\u0003\u0004<html>", "<svg/>", "%PDF-<html>",
                "<html-document>", "plain text", "<?xml version='1.0'?><feed/>"}) {
            byte[] data = body.getBytes(StandardCharsets.UTF_8);
            expect(false, Core.webpage(null, data, data.length));
        }
    }

    private static void progress() {
        expect(-1, Core.percent(231, -1));
        expect(-1, Core.percent(0, 0));
        expect(0, Core.percent(-1, 1024));
        expect(66, Core.percent(2, 3));
        expect(50, Core.percent(1L << 60, 1L << 61));
        expect(100, Core.percent(1100, 1024));
        expect("0 B", Core.bytes(0));
        expect("1.5 KB", Core.bytes(1536));
        expect("2 MB", Core.bytes(2097152));
        expect("1.2 GB", Core.bytes(1288490188L));
    }

    private static void concurrentDrafts() {
        String first = "我的草稿\nhttps://SITE.test:443/a.zip\nhttps://site.test/b.zip";
        String next = "https://site.test/c.zip";
        expect(first, Core.mergeIncoming(first, "https://site.test/a.zip#fragment"));
        expect(first + "\n" + next, Core.mergeIncoming(first,
                "https://site.test/b.zip\n" + next + "\n" + next));
        expect(next, Core.mergeIncoming("", next));
        expect("未写完\n" + next, Core.mergeIncoming("未写完", next));
        expect(first + "\n" + next, Core.mergeIncoming(first + "\n", next));
        StringBuilder text = new StringBuilder();
        for (int i = 0; i < 20; i++) text.append("https://x.test/").append(i).append('\n');
        String full = text.toString();
        expect(full, Core.mergeIncoming(full, "https://x.test/10"));
        rejected(() -> Core.mergeIncoming(full, next), "full draft");
        rejected(() -> Core.mergeIncoming(first, "not a link"), "invalid handoff");
        rejected(() -> Core.mergeIncoming(first, next + "\nhttp://site.test/login"), "mixed handoff");
        String max = new String(new char[Core.MAX_TEXT]).replace('\0', 'x');
        rejected(() -> Core.mergeIncoming(max, next), "no room for a new line");
        rejected(() -> Core.mergeIncoming(null, next), "oversized draft omitted from state");
    }

    private static void privacy() {
        expect(false, Core.fromText("https://example.org/\nhttps://example.org/missing.zip").sensitive);
        expect(false, Core.fromText("https://example.org/?").sensitive);
        expect(false, Core.fromText("https://example.org/?v=2").sensitive);
        expect(false, Core.fromText("https://example.org/?token=").sensitive);
        expect(false, Core.fromText("https://example.org/#?token=secret").sensitive);
        expect(true, Core.fromText("https://example.org/?%74oken=secret").sensitive);
        expect(true, Core.fromText("https://example.org/\nhttps://other.net/x?X-Amz-Signature=abc").sensitive);
        expect(true, Core.fromText("https://example.org/x?v=2&sig=abc").sensitive);
        expect(true, Core.fromText("https://example.org/x?pwd=abc").sensitive);
        expect(true, Core.fromText("https://example.org/file?passcode=abc").sensitive);
        expect(false, Core.stageName("Paperwing-film.mp4"));
        expect(false, Core.stageName("../pw-0123456789abcdef0123456789abcdef.part"));
        expect(false, Core.stageName("pw-0123456789abcdef0123456789abcdef.part.pdf"));
        expect(true, Core.stageName("pw-0123456789abcdef0123456789abcdef.part"));
    }

    private static void publish() throws IOException {
        byte[] source = new byte[3 * 1024 * 1024 + 13];
        for (int i = 0; i < source.length; i++) source[i] = (byte) (i * 43 + 17);
        BufferedInputStream input = new BufferedInputStream(new ByteArrayInputStream(source));
        expect(false, Core.webpage(null, input));
        ByteArrayOutputStream dest = new ByteArrayOutputStream();
        long[] bytes = {0};
        Core.copy(input, dest, source.length, () -> false, written -> bytes[0] = written);
        expect(true, Arrays.equals(source, dest.toByteArray()));
        expect((long) source.length, bytes[0]);
        byte[] html = "<html>Please log in</html>".getBytes(StandardCharsets.UTF_8);
        expect(true, Core.webpage("image/jpeg",
                new BufferedInputStream(new ByteArrayInputStream(html))));
        for (long expected : new long[]{source.length - 1, source.length + 1, 1L << 33}) {
            try {
                Core.copy(new ByteArrayInputStream(source), new ByteArrayOutputStream(), expected,
                        () -> false, written -> {});
                throw new AssertionError("Accepted wrong size: " + expected);
            } catch (EOFException correct) {
                checks++;
            }
        }
        dest.reset();
        try {
            Core.copy(new ByteArrayInputStream(source), dest, source.length,
                    () -> dest.size() > 0, written -> {});
            throw new AssertionError("Ignored cancellation");
        } catch (InterruptedIOException correct) {
            expect(true, dest.size() > 0 && dest.size() < source.length);
        }
    }

    private static void waiting() {
        expect(Connection.LOGIN, Core.connection(true, true, false, false, false));
        expect(Connection.LOCAL, Core.connection(false, false, false, false, false));
        expect(Connection.UNVERIFIED, Core.connection(true, false, false, false, false));
        expect(Connection.ROAMING, Core.connection(true, false, true, true, true));
        expect(Connection.CELLULAR, Core.connection(true, false, true, false, true));
        expect(Connection.ONLINE, Core.connection(true, false, true, false, false));
        expect(Hold.OFFLINE, Core.hold(Reason.PENDING, Connection.OFFLINE, -1, -1));
        expect(Hold.OFFLINE, Core.hold(Reason.NETWORK, Connection.OFFLINE, 12, -1));
        expect(Hold.LOGIN, Core.hold(Reason.PENDING, Connection.LOGIN, -1, -1));
        expect(Hold.LOCAL, Core.hold(Reason.PENDING, Connection.LOCAL, -1, -1));
        expect(Hold.UNVERIFIED, Core.hold(Reason.PENDING, Connection.UNVERIFIED, -1, -1));
        expect(Hold.UNVERIFIED, Core.hold(Reason.NETWORK, Connection.UNVERIFIED, 1024, 10));
        expect(Hold.ROAMING, Core.hold(Reason.PENDING, Connection.ROAMING, 1024, 10));
        expect(Hold.SCHEDULED, Core.hold(Reason.PENDING, Connection.ONLINE, 1024, 10));
        expect(Hold.SCHEDULED, Core.hold(Reason.PENDING, Connection.CELLULAR, -1, 10));
        expect(Hold.SCHEDULED, Core.hold(Reason.PENDING, Connection.CELLULAR, 1024, -1));
        expect(Hold.SCHEDULED, Core.hold(Reason.PENDING, Connection.CELLULAR, 1024, 1024));
        expect(Hold.WIFI, Core.hold(Reason.PENDING, Connection.CELLULAR, 1025, 1024));
        expect(Hold.WIFI, Core.hold(Reason.WIFI, Connection.ONLINE, -1, -1));
        expect(Hold.NETWORK, Core.hold(Reason.NETWORK, Connection.ONLINE, 512, -1));
        expect(Hold.RETRY, Core.hold(Reason.RETRY, Connection.OFFLINE, -1, -1));
        expect(Hold.PAUSED, Core.hold(Reason.OTHER, Connection.ONLINE, 12, -1));
        expect(Hold.UNKNOWN, Core.hold(Reason.PENDING, Connection.UNKNOWN, 12, -1));
        expect("", Core.progressText(0, -1, true));
        expect("1 KB", Core.progressText(0, 1024, true));
        expect("512 B / 1 KB", Core.progressText(512, 1024, true));
        expect("0 B / 1 KB", Core.progressText(0, 1024, false));
        expect("1 MB", Core.progressText(1048576, -1, false));
        expect(Core.progressText(1048576, -1, false), Core.progressText(1048580, -1, false));
    }

    public static void main(String[] args) throws IOException {
        links();
        envelopes();
        snippets();
        concurrentDrafts();
        filenames();
        webpages();
        progress();
        privacy();
        publish();
        waiting();
        System.out.println("OK  " + checks + " Paperwing core checks");
    }
}
