package app.paperwing.mobile;

import android.app.DownloadManager;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.database.sqlite.SQLiteDatabase;
import android.database.sqlite.SQLiteOpenHelper;
import android.net.Uri;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.webkit.MimeTypeMap;

import java.io.File;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import static android.app.DownloadManager.*;

/** All operations run on one application-wide worker, including queries and file reads. */
final class Downloads extends SQLiteOpenHelper {
    static final ExecutorService WORKER = Executors.newSingleThreadExecutor();
    static final String FOLDER = "Paperwing";
    static final int CANCELED = 32;
    private static Downloads instance;
    private final DownloadManager manager;

    static synchronized Downloads get(Context context) {
        if (instance == null) instance = new Downloads(context.getApplicationContext());
        return instance;
    }

    private Downloads(Context context) {
        super(context, "paperwing.db", null, 1);
        manager = context.getSystemService(DownloadManager.class);
    }

    static final class Task {
        final long id, created;
        final String url, name;
        int state;
        long downloaded, total;
        String detail;

        Task(Cursor rows) {
            id = rows.getLong(0);
            created = rows.getLong(1);
            url = rows.getString(2);
            name = rows.getString(3);
            state = rows.getInt(4);
            downloaded = rows.getLong(5);
            total = rows.getLong(6);
            detail = rows.getString(7);
        }

        boolean active() {
            return state == STATUS_PENDING || state == STATUS_RUNNING || state == STATUS_PAUSED;
        }

        boolean complete() {
            return state == STATUS_SUCCESSFUL;
        }

        String host() {
            return Uri.parse(url).getEncodedAuthority();
        }

        String status() {
            switch (state) {
                case STATUS_PENDING: return "等待中";
                case STATUS_RUNNING: return "下载中";
                case STATUS_PAUSED: return "等待恢复";
                case STATUS_SUCCESSFUL: return "已完成";
                case CANCELED: return "已取消";
                default: return "下载失败";
            }
        }
    }

    @Override public void onCreate(SQLiteDatabase db) {
        db.execSQL("CREATE TABLE tasks (id INTEGER PRIMARY KEY, created INTEGER NOT NULL, "
                + "url TEXT NOT NULL UNIQUE, name TEXT NOT NULL, state INTEGER NOT NULL, "
                + "done INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT -1, "
                + "detail TEXT NOT NULL DEFAULT '')");
    }

    @Override public void onUpgrade(SQLiteDatabase db, int oldVersion, int newVersion) {
        throw new IllegalStateException("Unsupported database version");
    }

    private static final String[] COLUMNS = {"id", "created", "url", "name", "state",
            "done", "total", "detail"};

    private List<Task> history(Long id) {
        List<Task> result = new ArrayList<>();
        String[] where = id == null ? null : new String[]{id.toString()};
        try (Cursor rows = getReadableDatabase().query("tasks", COLUMNS, where == null ? null : "id=?",
                where, null, null, "created DESC, id DESC")) {
            while (rows.moveToNext()) result.add(new Task(rows));
        }
        return result;
    }

    private void persist(Task task) {
        ContentValues data = new ContentValues();
        data.put("state", task.state);
        data.put("done", task.downloaded);
        data.put("total", task.total);
        data.put("detail", task.detail);
        getWritableDatabase().update("tasks", data, "id=?", new String[]{Long.toString(task.id)});
    }

    List<Task> refresh(boolean includeCompleted) {
        List<Task> tasks = history(null);
        List<Task> query = new ArrayList<>();
        for (Task task : tasks) {
            if (task.active() || (includeCompleted && task.complete())) query.add(task);
        }
        for (int i = 0; i < query.size(); i += 100) {
            refreshRows(query.subList(i, Math.min(i + 100, query.size())));
        }
        return tasks;
    }

    private void refreshRows(List<Task> tasks) {
        Map<Long, Task> outstanding = new HashMap<>();
        long[] ids = new long[tasks.size()];
        for (int i = 0; i < tasks.size(); i++) {
            Task task = tasks.get(i);
            ids[i] = task.id;
            outstanding.put(task.id, task);
        }
        try (Cursor rows = manager.query(new Query().setFilterById(ids))) {
            if (rows == null) throw new IllegalStateException("Download service unavailable");
            while (rows.moveToNext()) {
                Task task = outstanding.remove(rows.getLong(rows.getColumnIndexOrThrow(COLUMN_ID)));
                if (task == null) continue;
                int state = rows.getInt(rows.getColumnIndexOrThrow(COLUMN_STATUS));
                int reason = rows.getInt(rows.getColumnIndexOrThrow(COLUMN_REASON));
                long done = rows.getLong(rows.getColumnIndexOrThrow(COLUMN_BYTES_DOWNLOADED_SO_FAR));
                long total = rows.getLong(rows.getColumnIndexOrThrow(COLUMN_TOTAL_SIZE_BYTES));
                String detail = describe(state, reason);
                if (state == STATUS_SUCCESSFUL && !task.complete()) {
                    detail = checkFile(task.id, rows.getString(rows.getColumnIndexOrThrow(COLUMN_MEDIA_TYPE)));
                    if (!detail.isEmpty()) state = STATUS_FAILED;
                }
                boolean changed = task.state != state || !detail.equals(task.detail) || task.total != total;
                task.state = state;
                task.detail = detail;
                task.downloaded = Math.max(0, done);
                task.total = total;
                // Progress is authoritative in the system provider. Save transitions only.
                if (changed) persist(task);
            }
        }
        for (Task task : outstanding.values()) {
            fail(task, task.complete() ? "下载文件已移走或删除" : "系统下载任务已移除");
        }
    }

    private void fail(Task task, String detail) {
        task.state = STATUS_FAILED;
        task.detail = detail;
        persist(task);
    }

    private String checkFile(long id, String mime) {
        try (InputStream input = new ParcelFileDescriptor.AutoCloseInputStream(
                manager.openDownloadedFile(id))) {
            byte[] prefix = new byte[8192];
            int used = 0;
            while (used < prefix.length) {
                int n = input.read(prefix, used, prefix.length - used);
                if (n <= 0) break;
                used += n;
            }
            return Core.webpage(mime, prefix, used)
                    ? "服务器返回了网页，请换用文件直链。下载目录中可能留有该网页。"
                    : "";
        } catch (IOException | RuntimeException error) {
            return "无法读取下载文件，请检查下载目录";
        }
    }

    @SuppressWarnings("deprecation")
    private static String availableName(String name, Set<String> reserved) {
        File folder = new File(Environment.getExternalStoragePublicDirectory(
                Environment.DIRECTORY_DOWNLOADS), FOLDER);
        String file = Core.availableName(name, candidate ->
                reserved.contains(candidate.toLowerCase(Locale.ROOT)) || new File(folder, candidate).exists());
        reserved.add(file.toLowerCase(Locale.ROOT));
        return file;
    }

    private void reserveDownloadedNames(Set<String> reserved) {
        // Scoped storage can hide a public file from File.exists(). Query only this
        // app's successful downloads, including files left after "移除记录".
        try (Cursor rows = manager.query(new Query().setFilterByStatus(STATUS_SUCCESSFUL))) {
            if (rows == null) return;
            int title = rows.getColumnIndexOrThrow(COLUMN_TITLE);
            while (rows.moveToNext()) {
                String name = rows.getString(title);
                if (name != null) reserved.add(name.toLowerCase(Locale.ROOT));
            }
        }
    }

    static final class Batch {
        final String message;
        final int failed;

        Batch(String message, int failed) {
            this.message = message;
            this.failed = failed;
        }
    }

    Batch enqueue(List<Core.Link> selection) {
        List<Task> tasks = refresh(false);
        Set<String> existing = new HashSet<>();
        Set<String> names = new HashSet<>();
        for (Task task : tasks) {
            if (task.complete() || task.active()) existing.add(task.url);
            if (task.state != CANCELED) names.add(task.name.toLowerCase(Locale.ROOT));
        }
        reserveDownloadedNames(names);
        int added = 0, duplicate = 0, failed = 0;
        for (Core.Link link : selection) {
            if (!existing.add(link.url)) {
                duplicate++;
                continue;
            }
            try {
                String file = availableName(link.name, names);
                Request request = new Request(Uri.parse(link.url))
                        .setTitle(file)
                        .setDescription("Paperwing")
                        .setAllowedOverRoaming(false)
                        .setNotificationVisibility(Request.VISIBILITY_VISIBLE)
                        .setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS,
                                FOLDER + "/" + file);
                SQLiteDatabase db = getWritableDatabase();
                long id = manager.enqueue(request);
                if (id <= 0) throw new IllegalStateException("Download rejected");
                ContentValues data = new ContentValues();
                data.put("id", id);
                data.put("url", link.url);
                data.put("name", file);
                data.put("created", System.currentTimeMillis());
                data.put("state", STATUS_PENDING);
                // Only failed/canceled instances of this URL may be replaced on retry.
                db.replaceOrThrow("tasks", null, data);
                added++;
            } catch (RuntimeException error) {
                failed++;
            }
        }
        String result = added == 0 || added == selection.size() ? "" : "已添加 " + added + " 项";
        if (duplicate > 0) result += (result.isEmpty() ? "" : "，") + "已跳过 " + duplicate + " 项重复任务";
        if (failed > 0) result += (result.isEmpty() ? "" : "，") + failed + " 项添加失败，请检查系统下载管理器和存储空间";
        return new Batch(result, failed);
    }

    String cancel(long id) {
        List<Task> rows = history(id);
        if (rows.isEmpty() || !rows.get(0).active()) return "任务状态已改变";
        // remove() deletes the target too. Only use it after checking the live state
        // and after the user has explicitly confirmed cancellation.
        refreshRows(rows);
        Task task = rows.get(0);
        if (!task.active()) return "任务已结束";
        if (manager.remove(id) == 0) return "系统任务已移除";
        task.state = CANCELED;
        task.detail = "";
        persist(task);
        return "已取消下载";
    }

    String forget(long id) {
        List<Task> rows = history(id);
        if (rows.isEmpty() || rows.get(0).active()) return "正在下载的任务请先取消";
        getWritableDatabase().delete("tasks", "id=?", new String[]{Long.toString(id)});
        return "已移除记录，文件未删除";
    }

    Intent open(long id) {
        List<Task> rows = history(id);
        if (rows.isEmpty() || !rows.get(0).complete()) return null;
        Task task = rows.get(0);
        String mime = manager.getMimeTypeForDownloadedFile(id);
        String error = checkFile(id, mime);
        if (!error.isEmpty()) {
            fail(task, error);
            return null;
        }
        Uri uri = manager.getUriForDownloadedFile(id);
        if (uri == null || !"content".equals(uri.getScheme())) return null;
        if (mime == null || mime.isEmpty() || "application/octet-stream".equals(mime)) {
            String ext = task.name.substring(task.name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
            mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
        }
        return new Intent(Intent.ACTION_VIEW).setDataAndType(uri, mime == null ? "*/*" : mime)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
    }

    private static String describe(int state, int reason) {
        if (state == STATUS_PAUSED) {
            switch (reason) {
                case PAUSED_WAITING_FOR_NETWORK: return "网络恢复后将继续";
                case PAUSED_QUEUED_FOR_WIFI: return "等待连接 Wi-Fi";
                case PAUSED_WAITING_TO_RETRY: return "系统稍后会自动重试";
                default: return "系统暂停了下载";
            }
        }
        if (state != STATUS_FAILED) return "";
        switch (reason) {
            case ERROR_INSUFFICIENT_SPACE: return "存储空间不足";
            case ERROR_DEVICE_NOT_FOUND: return "存储设备不可用";
            case ERROR_FILE_ALREADY_EXISTS: return "文件已存在，重试将自动改名";
            case ERROR_FILE_ERROR: return "无法写入文件，请检查下载目录";
            case ERROR_TOO_MANY_REDIRECTS: return "重定向次数过多，请换用文件直链";
            case ERROR_HTTP_DATA_ERROR: return "网络传输中断";
            case ERROR_CANNOT_RESUME: return "服务器不支持继续下载，请重试";
            case 401: case 403: return "服务器拒绝访问，请换用无需登录的有效直链";
            case 404: case 410: return "文件不存在或链接已失效";
            default: return reason >= 400 && reason < 600 ? "服务器错误 · HTTP " + reason
                    : "系统下载失败，请检查网络和链接";
        }
    }
}
