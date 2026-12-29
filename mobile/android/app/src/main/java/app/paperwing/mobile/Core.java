package app.paperwing.mobile;

import java.io.BufferedInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.InterruptedIOException;
import java.io.OutputStream;
import java.net.URI;
import java.nio.Buffer;
import java.nio.ByteBuffer;
import java.nio.charset.CharacterCodingException;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;
import java.util.function.BooleanSupplier;
import java.util.function.LongConsumer;
import java.util.function.Predicate;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

/** Pure parsing, display and file rules. No Android or network dependencies. */
final class Core {
    static final int MAX_TEXT = 65536;
    static final int MAX_LINKS = 20;
    private static final String PREFIX = "paperwing://add?";
    private static final Pattern ENCODED = Pattern.compile("[a-zA-Z0-9_!~*'().%+-]+");
    private static final Pattern AUTHORITY = Pattern.compile(
            "([a-zA-Z0-9.-]{1,253}|\\[[0-9A-Fa-f:.]{2,45}])(?::([0-9]{1,5}))?");
    private static final Pattern LINK = Pattern.compile(
            "(?:^|[ \\r\\n（(「<【：，。])((?i:https?://)[^ \\r\\n」>】。，]+)");
    private Core() {}

    static final class Link {
        final String url, name, host;

        Link(String url, String name, String host) {
            this.url = url;
            this.name = name;
            this.host = host;
        }
    }

    static final class Draft {
        final List<Link> links = new ArrayList<>();
        int duplicates, invalid;
        boolean sensitive;
    }

    static Link parse(String value) {
        require(value != null && value.length() <= 8192);
        checkText(decode(value));
        URI uri = URI.create(value);
        require("https".equalsIgnoreCase(uri.getScheme()) && uri.getHost() != null
                && uri.getRawUserInfo() == null && uri.getRawAuthority() != null);
        Matcher parts = AUTHORITY.matcher(uri.getRawAuthority());
        require(parts.matches());
        String host = parts.group(1).toLowerCase(Locale.ROOT);
        if (!host.startsWith("[")) {
            for (String label : host.split("\\.", -1)) {
                require(!label.isEmpty() && label.length() <= 63 && !label.startsWith("-")
                        && !label.endsWith("-"));
            }
        }
        if (parts.group(2) != null) {
            int port = Integer.parseInt(parts.group(2));
            require(port > 0 && port <= 65535);
            if (port != 443) host += ":" + port;
        }
        String path = uri.getRawPath();
        if (path == null || path.isEmpty()) path = "/";
        String query = uri.getRawQuery();
        String url = URI.create("https://" + host + path + (query == null ? "" : "?" + query))
                .toASCIIString();
        require(url.length() <= 8192);
        return new Link(url, safeName(decode(path.substring(path.lastIndexOf('/') + 1))), host);
    }

    static List<Link> deepLinks(String envelope) {
        require(envelope != null && envelope.length() <= MAX_TEXT && envelope.startsWith(PREFIX));
        String[] params = envelope.substring(PREFIX.length()).split("&", MAX_LINKS + 1);
        require(params.length <= MAX_LINKS);
        List<Link> result = new ArrayList<>();
        for (String param : params) {
            require(param.startsWith("url="));
            String encoded = param.substring(4);
            require(ENCODED.matcher(encoded).matches());
            result.add(parse(decode(encoded)));
        }
        return result;
    }

    static Draft fromText(String text) {
        require(text != null && text.length() <= MAX_TEXT);
        Draft result = new Draft();
        Set<String> seen = new HashSet<>();
        Matcher found = LINK.matcher(text);
        while (found.find()) {
            String source = found.group(1);
            int offset = found.start(1);
            char before = offset > 0 ? text.charAt(offset - 1) : 0;
            if ((before == '（' && source.endsWith("）")) || (before == '(' && source.endsWith(")"))) {
                source = source.substring(0, source.length() - 1);
            }
            Link link;
            try {
                link = parse(source);
            } catch (IllegalArgumentException badUrl) {
                result.invalid++;
                continue;
            }
            require(result.links.size() + result.duplicates < MAX_LINKS);
            result.sensitive |= privateQuery(link.url);
            if (seen.add(link.url)) result.links.add(link);
            else result.duplicates++;
        }
        return result;
    }

    // Keep the original editor text and its link order intact. Saved checkbox
    // indexes stay valid and an incoming duplicate cannot re-select a link.
    static String mergeIncoming(String current, String incoming) {
        Draft existing = fromText(current);
        Draft extra = fromText(incoming);
        require(!extra.links.isEmpty() && extra.invalid == 0);
        Set<String> seen = new HashSet<>();
        for (Link link : existing.links) seen.add(link.url);
        StringBuilder merged = new StringBuilder(current);
        for (Link link : extra.links) {
            if (!seen.add(link.url)) continue;
            require(seen.size() + existing.duplicates <= MAX_LINKS);
            if (merged.length() > 0 && merged.charAt(merged.length() - 1) != '\n') merged.append('\n');
            require(link.url.length() <= MAX_TEXT - merged.length());
            merged.append(link.url);
        }
        return merged.toString();
    }

    private static final Pattern PRIVATE_PARAMETER = Pattern.compile(
            "(?i)(?:.*[-_.])?(?:token|accessToken|key|apiKey|secret|auth|authorization|signature"
                    + "|sig|session|sessionid|password|pwd|passcode|credential|ticket|code|bearer|cookie)");

    private static boolean privateQuery(String url) {
        int query = url.indexOf('?');
        if (query < 0) return false;
        for (String part : url.substring(query + 1).split("&")) {
            int equals = part.indexOf('=');
            if (equals > 0 && equals + 1 < part.length()
                    && PRIVATE_PARAMETER.matcher(decode(part.substring(0, equals))).matches()) {
                return true;
            }
        }
        return false;
    }

    private static void checkText(String s) {
        for (int i = 0; i < s.length();) {
            int c = s.codePointAt(i);
            int kind = Character.getType(c);
            require(!Character.isISOControl(c) && kind != Character.FORMAT
                    && kind != Character.SURROGATE && kind != Character.LINE_SEPARATOR
                    && kind != Character.PARAGRAPH_SEPARATOR);
            i += Character.charCount(c);
        }
    }

    private static void require(boolean valid) {
        if (!valid) throw new IllegalArgumentException("Invalid download link");
    }

    // Unlike form decoding, a literal '+' survives unchanged. Reject malformed UTF-8.
    private static String decode(String value) {
        if (value.indexOf('%') == -1) return value;
        StringBuilder out = new StringBuilder(value.length());
        ByteBuffer bytes = ByteBuffer.allocate(value.length() / 3);
        for (int i = 0; i < value.length();) {
            if (value.charAt(i) != '%') {
                out.append(value.charAt(i++));
                continue;
            }
            // The covariant ByteBuffer methods are absent on older Android releases.
            ((Buffer) bytes).clear();
            while (i < value.length() && value.charAt(i) == '%') {
                require(i + 2 < value.length());
                int high = Character.digit(value.charAt(i + 1), 16);
                int low = Character.digit(value.charAt(i + 2), 16);
                require(high >= 0 && low >= 0);
                bytes.put((byte) (high * 16 + low));
                i += 3;
            }
            ((Buffer) bytes).flip();
            try {
                out.append(StandardCharsets.UTF_8.newDecoder().decode(bytes));
            } catch (CharacterCodingException badInput) {
                throw new IllegalArgumentException("Invalid UTF-8");
            }
        }
        return out.toString();
    }

    static String safeName(String segment) {
        // The framework may interpret subpaths as encoded URI paths. Keep '%' and '#'
        // out of the filename, including when the server double-escapes a separator.
        String name = segment.replaceAll("[\\p{Cntrl}\\\\/:*?\"<>|%#]", "_");
        int from = 0, to = name.length();
        while (from < to && (name.charAt(from) == '.' || name.charAt(from) <= ' ')) from++;
        while (to > from && (name.charAt(to - 1) == '.' || name.charAt(to - 1) <= ' ')) to--;
        if (to == from) return "download";
        name = name.substring(from, to);
        if (name.getBytes(StandardCharsets.UTF_8).length <= 180) return name;
        int dot = name.lastIndexOf('.');
        String ext = dot > 0 && name.length() - dot <= 24 ? name.substring(dot) : "";
        int end = Math.min(180, name.length() - ext.length());
        while ((name.substring(0, end) + ext).getBytes(StandardCharsets.UTF_8).length > 180
                || Character.isHighSurrogate(name.charAt(end - 1))) end--;
        return name.substring(0, end) + ext;
    }

    static String variant(String name, int copy) {
        if (copy <= 1) return name;
        int dot = name.lastIndexOf('.');
        if (dot <= 0) dot = name.length();
        return name.substring(0, dot) + " (" + copy + ")" + name.substring(dot);
    }

    static String availableName(String name, Predicate<String> taken) {
        for (int copy = 1; copy <= 10000; copy++) {
            String candidate = variant(name, copy);
            if (!taken.test(candidate)) return candidate;
        }
        throw new IllegalStateException("No available filename");
    }

    enum Connection { UNKNOWN, OFFLINE, LOGIN, LOCAL, UNVERIFIED, ROAMING, CELLULAR, ONLINE }
    enum Reason { PENDING, NETWORK, WIFI, RETRY, OTHER }
    enum Hold {
        UNKNOWN("等待系统调度", "暂时无法读取网络状态，请确认网络可用。"),
        OFFLINE("未连接网络", "请检查飞行模式，连接 Wi-Fi 或开启移动数据。"),
        LOGIN("等待网络登录", "请在系统设置中登录网络，或切换网络。"),
        LOCAL("当前网络仅限本地", "请换用可上网的 Wi-Fi 或移动网络。"),
        UNVERIFIED("网络待验证", "系统尚未确认能上网，请稍候或切换网络。"),
        ROAMING("等待非漫游网络", "下载不使用漫游流量，请连接 Wi-Fi。"),
        SCHEDULED("等待系统调度", "若长时间未开始，请检查系统下载管理器。"),
        NETWORK("等待可用网络", "请检查系统流量限制，或切换网络。"),
        WIFI("等待 Wi-Fi", "文件超过移动网络下载上限，请连接 Wi-Fi。"),
        RETRY("等待自动重试", "若多次重试仍无进展，请检查网络和链接。"),
        PAUSED("系统已暂停", "原因未知，请检查下载管理器和后台数据限制。");

        final String title, advice;

        Hold(String title, String advice) {
            this.title = title;
            this.advice = advice;
        }
    }

    static Connection connection(boolean internet, boolean portal, boolean validated,
                                 boolean roaming, boolean meteredCellular) {
        if (portal) return Connection.LOGIN;
        if (!internet) return Connection.LOCAL;
        if (!validated) return Connection.UNVERIFIED;
        if (roaming) return Connection.ROAMING;
        return meteredCellular ? Connection.CELLULAR : Connection.ONLINE;
    }

    static Hold hold(Reason reason, Connection network, long total, long mobileLimit) {
        // Honor specific system pause reasons. Connectivity is a hint only when
        // the manager has not explained the wait or is itself awaiting a network.
        if (reason == Reason.WIFI) return Hold.WIFI;
        if (reason == Reason.RETRY) return Hold.RETRY;
        if (reason == Reason.OTHER) return Hold.PAUSED;
        switch (network) {
            case OFFLINE: return Hold.OFFLINE;
            case LOGIN: return Hold.LOGIN;
            case LOCAL: return Hold.LOCAL;
            case UNVERIFIED: return Hold.UNVERIFIED;
            case ROAMING: return Hold.ROAMING;
            case CELLULAR:
                if (mobileLimit >= 0 && total > mobileLimit) return Hold.WIFI;
                break;
            case UNKNOWN: return reason == Reason.NETWORK ? Hold.NETWORK : Hold.UNKNOWN;
            default: break;
        }
        return reason == Reason.NETWORK ? Hold.NETWORK : Hold.SCHEDULED;
    }

    static String progressText(long downloaded, long total, boolean waiting) {
        if (waiting && downloaded <= 0) return total > 0 ? bytes(total) : "";
        return bytes(downloaded) + (total > 0 ? " / " + bytes(total) : "");
    }

    static int percent(long downloaded, long total) {
        if (total <= 0) return -1;
        return (int) Math.min(100, Math.max(0, downloaded) * 100.0 / total);
    }

    static String bytes(long amount) {
        if (amount < 1024) return Math.max(amount, 0) + " B";
        String[] units = {"KB", "MB", "GB", "TB", "PB", "EB"};
        double size = amount / 1024.0;
        int unit = 0;
        while (size >= 1024 && unit < units.length - 1) {
            size /= 1024;
            unit++;
        }
        return String.format(Locale.ROOT, "%.1f", size).replaceFirst("\\.0$", "") + " " + units[unit];
    }

    static boolean stageName(String value) {
        return value != null && value.matches("pw-[0-9a-f]{32}\\.part");
    }

    static boolean webpage(String mime, BufferedInputStream input) throws IOException {
        byte[] prefix = new byte[8192];
        int used = 0;
        input.mark(prefix.length);
        while (used < prefix.length) {
            int n = input.read(prefix, used, prefix.length - used);
            if (n <= 0) break;
            used += n;
        }
        input.reset();
        return webpage(mime, prefix, used);
    }

    static void copy(InputStream input, OutputStream output, long expected, BooleanSupplier stop,
                     LongConsumer progress) throws IOException {
        byte[] buffer = new byte[256 * 1024];
        long total = 0;
        while (true) {
            if (stop.getAsBoolean()) throw new InterruptedIOException();
            int read = input.read(buffer);
            if (read < 0) break;
            if (read == 0 || read > expected - total) throw new EOFException();
            output.write(buffer, 0, read);
            total += read;
            progress.accept(total);
        }
        if (total != expected) throw new EOFException();
        output.flush();
    }

    private static final Pattern HTML = Pattern.compile(
            "(?i)<(?:!doctype\\s+html|html|head|title|meta|body|style|script|iframe|link|"
            + "form|h[1-6]|div|p|main|noscript)(?=[\\s>/]|$)");

    static boolean webpage(String mime, byte[] bytes, int length) {
        if (mime != null) {
            String type = mime.split(";", 2)[0].trim();
            if ("text/html".equalsIgnoreCase(type)
                    || "application/xhtml+xml".equalsIgnoreCase(type)) return true;
        }
        // HTML tags are ASCII. Strip interleaved NULs and BOMs from UTF-16/32 too.
        String body = new String(bytes, 0, length, StandardCharsets.UTF_8).replace("\0", "");
        int start = 0;
        while (start < body.length()) {
            char c = body.charAt(start);
            if (Character.isWhitespace(c) || c == '\uFEFF' || c == '\uFFFD') {
                start++;
            } else if (body.startsWith("<!--", start)) {
                int end = body.indexOf("-->", start + 4);
                if (end < 0) return false;
                start = end + 3;
            } else if (body.startsWith("<?", start)) {
                int end = body.indexOf("?>", start + 2);
                if (end < 0) return false;
                start = end + 2;
            } else {
                break;
            }
        }
        return HTML.matcher(body).region(start, body.length()).lookingAt();
    }
}
