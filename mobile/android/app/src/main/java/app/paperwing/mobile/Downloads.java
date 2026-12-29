package app.paperwing.mobile;

import android.app.DownloadManager;
import android.content.ContentValues;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.database.sqlite.SQLiteDatabase;
import android.database.sqlite.SQLiteOpenHelper;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;

import java.io.BufferedInputStream;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import java.util.UUID;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

import static android.app.DownloadManager.*;

/** One worker serializes state changes from UI, system callbacks and process recovery.
 * A separate sequential copy worker keeps progress and cancellation responsive. */
final class Downloads extends SQLiteOpenHelper {
    static final ExecutorService WORKER = Executors.newSingleThreadExecutor();
    private static final ExecutorService COPIER = Executors.newSingleThreadExecutor();
    static final String FOLDER = "Paperwing";
    static final int CANCELED = 32;
    static final int SAVING = 64;
    static final int CANCELING = 128;
    private static Downloads instance;
    private final Context app;
    private final DownloadManager manager;
    private final Map<Long, Publication> transfers = new HashMap<>();

    static synchronized Downloads get(Context context) {
        if (instance == null) instance = new Downloads(context.getApplicationContext());
        return instance;
    }

    private Downloads(Context context) {
        super(context, "paperwing.db", null, 2);
        app = context;
        manager = context.getSystemService(DownloadManager.class);
    }

    static final class Task {
        final long id, created;
        final String url;
        String name, stage, destination;
        int state, pauseReason;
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
            stage = rows.getString(8);
            destination = rows.getString(9);
        }

        boolean active() {
            return state == STATUS_PENDING || state == STATUS_RUNNING || state == STATUS_PAUSED
                    || state == SAVING || state == CANCELING;
        }

        boolean legacyTransfer() {
            return active() && stage.isEmpty();
        }

        boolean canCancel() {
            return state != CANCELING && (state != SAVING || Build.VERSION.SDK_INT >= 29);
        }

        boolean complete() {
            return state == STATUS_SUCCESSFUL;
        }

        boolean folderOnly() {
            return complete() && destination.startsWith("file://");
        }

        boolean waiting() {
            return state == STATUS_PENDING || state == STATUS_PAUSED;
        }

        Core.Hold hold(Core.Connection connection, long mobileLimit) {
            if (!waiting()) return null;
            Core.Reason reason = Core.Reason.PENDING;
            if (state == STATUS_PAUSED) {
                switch (pauseReason) {
                    case PAUSED_WAITING_FOR_NETWORK: reason = Core.Reason.NETWORK; break;
                    case PAUSED_QUEUED_FOR_WIFI: reason = Core.Reason.WIFI; break;
                    case PAUSED_WAITING_TO_RETRY: reason = Core.Reason.RETRY; break;
                    default: reason = Core.Reason.OTHER; break;
                }
            }
            return Core.hold(reason, connection, total, mobileLimit);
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
                case SAVING: return "正在保存";
                case CANCELING: return "正在取消";
                default: return "下载失败";
            }
        }
    }

    @Override public void onCreate(SQLiteDatabase db) {
        db.execSQL("CREATE TABLE tasks (id INTEGER PRIMARY KEY, created INTEGER NOT NULL, "
                + "url TEXT NOT NULL UNIQUE, name TEXT NOT NULL, state INTEGER NOT NULL, "
                + "done INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT -1, "
                + "detail TEXT NOT NULL DEFAULT '', stage TEXT NOT NULL DEFAULT '', "
                + "destination TEXT NOT NULL DEFAULT '')");
    }

    @Override public void onUpgrade(SQLiteDatabase db, int oldVersion, int newVersion) {
        if (oldVersion == 1) {
            // Empty stage identifies pre-existing public DownloadManager targets.
            // No cleanup or cancellation path may delete one of these files.
            db.execSQL("ALTER TABLE tasks ADD COLUMN stage TEXT NOT NULL DEFAULT ''");
            db.execSQL("ALTER TABLE tasks ADD COLUMN destination TEXT NOT NULL DEFAULT ''");
        }
    }

    private static final String[] COLUMNS = {"id", "created", "url", "name", "state",
            "done", "total", "detail", "stage", "destination"};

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
        data.put("name", task.name);
        data.put("stage", task.stage);
        data.put("destination", task.destination);
        getWritableDatabase().update("tasks", data, "id=?", new String[]{Long.toString(task.id)});
    }

    List<Task> refresh(boolean includeCompleted) {
        List<Task> tasks = history(null);
        List<Task> query = new ArrayList<>();
        for (Task task : tasks) {
            if (!task.active()) {
                if (!task.stage.isEmpty()) release(task);
                if (task.complete() && includeCompleted) {
                    if (task.destination.isEmpty()) query.add(task);
                    else if (!present(task)) fail(task, "下载文件已移走或删除");
                }
                continue;
            }
            Publication current = transfers.get(task.id);
            if (current != null) {
                task.downloaded = current.copied;
                task.detail = current.writing ? "" : "等待写入下载目录";
                continue;
            }
            if (task.state == SAVING || task.state == CANCELING) {
                if (recover(task)) continue;
            }
            query.add(task);
        }
        for (int i = 0; i < query.size(); i += 100) {
            refreshRows(query.subList(i, Math.min(i + 100, query.size())));
        }
        return tasks;
    }

    private boolean present(Task task) {
        if (task.folderOnly()) {
            // Storage can be offline or permission may have changed. Only a
            // verified absence is sufficient to turn a saved item into a failure.
            if (!Environment.MEDIA_MOUNTED.equals(Environment.getExternalStorageState())) return true;
            String path = Uri.parse(task.destination).getPath();
            if (path == null) return true;
            try {
                return !java.nio.file.Files.notExists(new File(path).toPath());
            } catch (SecurityException unavailable) {
                return true;
            }
        }
        // Reading just the row avoids reopening a large collection of files on resume.
        try (Cursor rows = app.getContentResolver().query(Uri.parse(task.destination),
                new String[]{"_id"}, null, null, null)) {
            return rows == null || rows.moveToFirst();
        } catch (RuntimeException unavailable) {
            return true; // A transient provider error does not establish that the file is gone.
        }
    }

    private boolean recover(Task task) {
        if (!task.destination.isEmpty()) {
            Uri target = Uri.parse(task.destination);
            if (Build.VERSION.SDK_INT < 29 || !"content".equals(target.getScheme())) {
                // Android 8/9 cannot hide an incomplete public file. Never resume by
                // truncating an existing path, even when a previous run created it.
                fail(task, "上次保存中断，请检查下载目录后重试");
                return true;
            }
            String name;
            try {
                name = Publication.Store.publishedName(app, target);
            } catch (FileNotFoundException expired) {
                // Android may expire an interrupted pending item before we return.
                name = null;
            } catch (IOException | RuntimeException uncertain) {
                fail(task, "无法确认上次保存结果，请检查下载目录");
                return true;
            }
            if (name != null) {
                finish(task, target, name);
                return true;
            }
            Publication.Store.discard(app, target);
            task.destination = "";
        }
        if (task.state == CANCELING) {
            canceled(task);
            return true;
        }
        // Restart only the local copy. No second network request.
        task.state = STATUS_RUNNING;
        persist(task);
        return false;
    }

    /** The receiver never accepts paths or URLs. The local ledger supplies both. */
    boolean awaiting(long id) {
        List<Task> tasks = history(id);
        return !tasks.isEmpty() && tasks.get(0).active();
    }

    void onCompleted(long id, Runnable done) {
        if (awaiting(id)) refresh(false);
        Publication transfer = transfers.get(id);
        if (transfer == null) done.run();
        else transfer.listeners.add(done);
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
                task.pauseReason = reason;
                long done = rows.getLong(rows.getColumnIndexOrThrow(COLUMN_BYTES_DOWNLOADED_SO_FAR));
                long total = rows.getLong(rows.getColumnIndexOrThrow(COLUMN_TOTAL_SIZE_BYTES));
                String detail = describe(state, reason);
                if (state == STATUS_SUCCESSFUL && !task.complete()) {
                    String type = rows.getString(rows.getColumnIndexOrThrow(COLUMN_MEDIA_TYPE));
                    if (!task.stage.isEmpty()) {
                        if (ownsStage(task, rows)) startCopy(task, type);
                        else fail(task, "无法核对临时文件，请重试");
                        continue;
                    }
                    detail = checkFile(manager.getUriForDownloadedFile(task.id), type);
                    if (!detail.isEmpty()) state = STATUS_FAILED;
                }
                boolean changed = task.state != state || !detail.equals(task.detail) || task.total != total;
                task.state = state;
                task.detail = detail;
                task.downloaded = Math.max(0, done);
                task.total = total;
                // Progress is authoritative in the system provider. Save transitions only.
                if (changed) persist(task);
                if (state == STATUS_FAILED && !task.stage.isEmpty()) release(task);
            }
        }
        for (Task task : outstanding.values()) {
            fail(task, task.complete() ? "下载文件已移走或删除" : "系统下载任务已移除");
        }
    }

    private void fail(Task task, String detail) {
        task.state = STATUS_FAILED;
        task.detail = detail;
        task.destination = "";
        persist(task);
        if (!task.stage.isEmpty()) release(task);
    }

    private void startCopy(Task task, String mime) {
        Publication transfer;
        try {
            transfer = Publication.prepare(app, task, mime);
        } catch (IOException | RuntimeException problem) {
            fail(task, Publication.error(problem));
            return;
        }
        task.state = SAVING;
        task.detail = "";
        task.downloaded = 0;
        task.total = transfer.size;
        task.destination = transfer.destination.toString();
        try {
            // Persist the pending row before copying. A restart can tell a finished
            // publication apart from a partially filled private pending item.
            persist(task);
            transfers.put(task.id, transfer);
            COPIER.execute(() -> {
                String problem = "";
                try (Publication copy = transfer) {
                    copy.copy();
                } catch (IOException | RuntimeException failed) {
                    problem = Publication.error(failed);
                }
                String error = problem;
                WORKER.execute(() -> copied(transfer, error));
            });
        } catch (RuntimeException failure) {
            transfer.close();
            transfers.remove(task.id);
            if (Build.VERSION.SDK_INT >= 29) Publication.Store.discard(app, transfer.destination);
            throw failure;
        }
    }

    private void copied(Publication transfer, String error) {
        transfers.remove(transfer.id);
        try {
            List<Task> rows = history(transfer.id);
            if (rows.isEmpty()) return;
            Task task = rows.get(0);
            if (!task.stage.equals(transfer.stage)
                    || !task.destination.equals(transfer.destination.toString())) return;
            if (transfer.stop || task.state == CANCELING || !error.isEmpty()) {
                if (Build.VERSION.SDK_INT >= 29) Publication.Store.discard(app, transfer.destination);
                if (transfer.stop || task.state == CANCELING) canceled(task);
                else fail(task, error);
                return;
            }
            Uri target;
            String name = task.name;
            try {
                target = transfer.publish();
                if (Build.VERSION.SDK_INT >= 29) {
                    String actual = Publication.Store.publishedName(app, target);
                    if (actual != null) name = actual;
                }
            } catch (IOException | RuntimeException problem) {
                // A provider can commit even if the response is lost. Re-read the
                // pending flag before attempting any cleanup or another publication.
                if (Build.VERSION.SDK_INT >= 29) {
                    if (recover(task)) return;
                }
                fail(task, Publication.error(problem));
                return;
            }
            finish(task, target, name);
        } catch (RuntimeException storageUnavailable) {
            // The durable SAVING checkpoint survives database-full and provider
            // failures. A later refresh will check the destination before copying.
        } finally {
            for (Runnable listener : transfer.listeners) listener.run();
        }
    }

    private void finish(Task task, Uri result, String name) {
        task.state = STATUS_SUCCESSFUL;
        task.downloaded = task.total;
        task.name = name;
        task.destination = result.toString();
        task.detail = task.folderOnly() ? "文件已保存在下载 / Paperwing，系统下载列表未能登记。" : "";
        persist(task);
        release(task);
    }

    private void canceled(Task task) {
        task.state = CANCELED;
        task.detail = "";
        task.destination = "";
        persist(task);
        release(task);
    }

    private boolean ownsStage(Task task, Cursor row) {
        if (!Core.stageName(task.stage)) return false;
        File directory = app.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS);
        if (directory == null) return false;
        String local = row.getString(row.getColumnIndexOrThrow(COLUMN_LOCAL_URI));
        if (local != null) {
            Uri uri = Uri.parse(local);
            return "file".equals(uri.getScheme())
                    && new File(directory, task.stage).getAbsolutePath().equals(uri.getPath());
        }
        // An unstarted request may have no local file yet. Restrict cancellation
        // to that exact URL and label, and never accept a completed public target.
        return row.getInt(row.getColumnIndexOrThrow(COLUMN_STATUS)) != STATUS_SUCCESSFUL
                && task.url.equals(row.getString(row.getColumnIndexOrThrow(COLUMN_URI)))
                && task.name.equals(row.getString(row.getColumnIndexOrThrow(COLUMN_TITLE)));
    }

    private void release(Task task) {
        if (!Core.stageName(task.stage) || task.active()) return;
        // remove() can delete a file. Only call it on the matching private random
        // staging path. Published content URIs and legacy targets never reach it.
        try (Cursor row = manager.query(new Query().setFilterById(task.id))) {
            if (row == null) return;
            if (row.moveToFirst()) {
                if (!ownsStage(task, row)) return;
                manager.remove(task.id);
            }
            task.stage = "";
            persist(task);
        } catch (RuntimeException temporarilyUnavailable) {
            // Retain the stage marker in SQLite so the next refresh can retry.
        }
    }

    private String checkFile(Uri uri, String mime) {
        if (uri == null || !"content".equals(uri.getScheme())) return "找不到下载文件";
        try (InputStream raw = app.getContentResolver().openInputStream(uri)) {
            if (raw == null) return "无法读取下载文件，请检查下载目录";
            return Core.webpage(mime, new BufferedInputStream(raw))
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
        if (Build.VERSION.SDK_INT >= 29) Publication.Store.reserveExisting(app, reserved);
    }

    static final class Batch {
        final String message;
        final int failed;

        Batch(String message, int failed) {
            this.message = message;
            this.failed = failed;
        }
    }

    @SuppressWarnings("deprecation")
    Batch enqueue(List<Core.Link> selection) {
        List<Task> tasks = refresh(false);
        Set<String> existing = new HashSet<>();
        Set<String> names = new HashSet<>();
        for (Task task : tasks) {
            if (task.complete() || task.active()) {
                existing.add(task.url);
                names.add(task.name.toLowerCase(Locale.ROOT));
            }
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
                String stage = "pw-" + UUID.randomUUID().toString().replace("-", "") + ".part";
                Request request = new Request(Uri.parse(link.url))
                        .setTitle(file)
                        .setDescription("Paperwing")
                        .setAllowedOverRoaming(false)
                        .setNotificationVisibility(Request.VISIBILITY_VISIBLE)
                        .setDestinationInExternalFilesDir(app, Environment.DIRECTORY_DOWNLOADS, stage);
                if (Build.VERSION.SDK_INT < 29) request.setVisibleInDownloadsUi(false);
                SQLiteDatabase db = getWritableDatabase();
                long id = manager.enqueue(request);
                if (id <= 0) throw new IllegalStateException("Download rejected");
                ContentValues data = new ContentValues();
                data.put("id", id);
                data.put("url", link.url);
                data.put("name", file);
                data.put("stage", stage);
                data.put("created", System.currentTimeMillis());
                data.put("state", STATUS_PENDING);
                // Only failed/canceled instances of this URL may be replaced on retry.
                try {
                    db.replaceOrThrow("tasks", null, data);
                } catch (RuntimeException storeFull) {
                    // This exact request was just created with a private target.
                    manager.remove(id);
                    throw storeFull;
                }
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
        Task task = rows.get(0);
        if (task.legacyTransfer()) return "旧版任务请在系统下载管理器中操作";
        if (!task.canCancel()) return "正在完成当前操作";
        Publication current = transfers.get(id);
        if (current != null) {
            task.state = CANCELING;
            persist(task);
            current.stop = true;
            return "正在取消保存";
        }
        if (task.state == SAVING && recover(task)) return "任务已结束";
        canceled(task);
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
        Uri uri = task.destination.isEmpty() ? manager.getUriForDownloadedFile(id)
                : Uri.parse(task.destination);
        if (task.folderOnly()) return new Intent(DownloadManager.ACTION_VIEW_DOWNLOADS);
        String mime = uri == null ? null : app.getContentResolver().getType(uri);
        String error = checkFile(uri, mime);
        if (!error.isEmpty()) {
            fail(task, error);
            return null;
        }
        mime = Publication.mediaType(task.name, mime);
        return new Intent(Intent.ACTION_VIEW).setDataAndType(uri,
                mime.equals("application/octet-stream") ? "*/*" : mime)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
    }

    private static String describe(int state, int reason) {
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
