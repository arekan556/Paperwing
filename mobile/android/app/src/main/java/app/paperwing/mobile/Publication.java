package app.paperwing.mobile;

import android.app.DownloadManager;
import android.content.ContentResolver;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.os.ParcelFileDescriptor;
import android.os.StatFs;
import android.provider.MediaStore;
import android.system.ErrnoException;
import android.system.OsConstants;
import android.webkit.MimeTypeMap;

import java.io.BufferedInputStream;
import java.io.Closeable;
import java.io.EOFException;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.FileAlreadyExistsException;
import java.nio.file.Files;
import java.nio.file.StandardOpenOption;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.Set;

/**
 * A private, verified source and a new destination. The repository owns the state
 * changes. Only the streaming part runs on the copy thread.
 */
final class Publication implements Closeable {
    static final class Rejected extends IOException {
        private static final long serialVersionUID = 1L;
        Rejected(String reason) { super(reason); }
    }

    final long id, size;
    final String name, mime, stage;
    final Uri destination;
    final List<Runnable> listeners = new ArrayList<>();
    private final Context app;
    private final BufferedInputStream source;
    volatile boolean stop, writing;
    volatile long copied;

    private Publication(Context app, Downloads.Task task, BufferedInputStream source, long size,
                        String mime, Uri destination) {
        this.app = app;
        this.id = task.id;
        this.stage = task.stage;
        this.name = task.name;
        this.source = source;
        this.size = size;
        this.mime = mime;
        this.destination = destination;
    }

    static Publication prepare(Context app, Downloads.Task task, String type) throws IOException {
        ParcelFileDescriptor file = app.getSystemService(DownloadManager.class).openDownloadedFile(task.id);
        BufferedInputStream source = new BufferedInputStream(
                new ParcelFileDescriptor.AutoCloseInputStream(file));
        try {
            long size = file.getStatSize();
            if (size < 0) throw new Rejected("无法确认临时文件大小，请重试");
            if (Core.webpage(type, source)) {
                throw new Rejected("服务器返回了网页，未保存文件。请换用文件直链。");
            }
            checkSpace(app, size);
            String mime = mediaType(task.name, type);
            Uri target = Build.VERSION.SDK_INT >= 29
                    ? Store.reserve(app, task.name, mime) : legacyFile(task.name);
            return new Publication(app, task, source, size, mime, target);
        } catch (IOException | RuntimeException error) {
            try { source.close(); } catch (IOException ignored) {}
            throw error;
        }
    }

    // Recheck when the queued copy starts: other downloads may have filled the volume.
    private static void checkSpace(Context app, long size) throws IOException {
        File dir = app.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS);
        if (dir == null) throw new Rejected("存储设备不可用，请稍后重试");
        long space = new StatFs(dir.getAbsolutePath()).getAvailableBytes();
        if (size > space) throw new Rejected("存储空间不足。保存时还需 " + Core.bytes(size - space)
                + "，请清理空间后重试。");
    }

    @SuppressWarnings("deprecation")
    private static Uri legacyFile(String name) throws IOException {
        File folder = new File(Environment.getExternalStoragePublicDirectory(
                Environment.DIRECTORY_DOWNLOADS), Downloads.FOLDER);
        Files.createDirectories(folder.toPath());
        return Uri.fromFile(new File(folder, name));
    }

    void copy() throws IOException {
        writing = true;
        if (stop) return;
        checkSpace(app, size);
        try (OutputStream out = Build.VERSION.SDK_INT >= 29
                ? Store.openEmpty(app, destination)
                : Files.newOutputStream(new File(destination.getPath()).toPath(),
                        StandardOpenOption.CREATE_NEW, StandardOpenOption.WRITE)) {
            Core.copy(source, out, size, () -> stop, bytes -> copied = bytes);
        }
    }

    @SuppressWarnings("deprecation")
    Uri publish() throws IOException {
        if (copied != size || stop) throw new EOFException();
        if (Build.VERSION.SDK_INT >= 29) {
            Store.publish(app, destination);
            return destination;
        }
        DownloadManager manager = app.getSystemService(DownloadManager.class);
        // Android 8 and 9 reject hidden completed rows without the additional
        // DOWNLOAD_WITHOUT_NOTIFICATION permission. Use a normal completion notification.
        try {
            long publicId = manager.addCompletedDownload(name, "Paperwing", true, mime,
                    destination.getPath(), size, true);
            if (publicId >= 0) {
                Uri result = manager.getUriForDownloadedFile(publicId);
                if (result != null && "content".equals(result.getScheme())) return result;
            }
        } catch (RuntimeException unavailable) {
            // The file has already been written and closed. A secondary index
            // failure must not start another network transfer or overwrite it.
        }
        // Internal location only. A file URI must never leave the application.
        return destination;
    }

    @Override public void close() {
        try { source.close(); } catch (IOException ignored) {}
    }

    static String error(Exception error) {
        if (error instanceof Rejected) return error.getMessage();
        if (error instanceof FileAlreadyExistsException) return "文件已存在，重试将自动改名";
        if (error instanceof EOFException) return "文件大小发生变化，请重试";
        for (Throwable cause = error; cause != null; cause = cause.getCause()) {
            if (cause instanceof ErrnoException && ((ErrnoException) cause).errno == OsConstants.ENOSPC) {
                return "存储空间不足，请清理空间后重试";
            }
        }
        return "保存失败，请检查下载目录和可用空间";
    }

    static String mediaType(String name, String mime) {
        String type = mime == null ? "" : mime.split(";", 2)[0].trim().toLowerCase(Locale.ROOT);
        if (type.indexOf('/') > 0 && !type.equals("application/octet-stream")
                && !type.equals("application/unknown") && !type.contains("*")) return type;
        String ext = name.substring(name.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT);
        String fromName = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext);
        return fromName == null ? "application/octet-stream" : fromName;
    }

    /** Content operations are restricted to a single app-owned, pending Downloads row. */
    static final class Store {
        private static final Uri DOWNLOADS = MediaStore.Downloads.getContentUri(
                MediaStore.VOLUME_EXTERNAL_PRIMARY);
        private static final String PENDING = MediaStore.MediaColumns.IS_PENDING;
        private static final String TITLE = MediaStore.MediaColumns.DISPLAY_NAME;
        private static final String OWNER = MediaStore.MediaColumns.OWNER_PACKAGE_NAME;

        static void reserveExisting(Context app, Set<String> reserved) {
            String path = Environment.DIRECTORY_DOWNLOADS + "/" + Downloads.FOLDER + "/";
            try (Cursor rows = app.getContentResolver().query(DOWNLOADS, new String[]{TITLE},
                    MediaStore.MediaColumns.RELATIVE_PATH + "=?", new String[]{path}, null)) {
                if (rows == null) return;
                while (rows.moveToNext()) {
                    String name = rows.getString(0);
                    if (name != null) reserved.add(name.toLowerCase(Locale.ROOT));
                }
            } catch (RuntimeException unavailable) {
                // Insertion still allocates a unique name. Never open an existing path.
            }
        }

        static Uri reserve(Context app, String name, String mime) throws IOException {
            ContentValues values = new ContentValues();
            values.put(TITLE, name);
            values.put(MediaStore.MediaColumns.MIME_TYPE, mime);
            values.put(MediaStore.MediaColumns.RELATIVE_PATH,
                    Environment.DIRECTORY_DOWNLOADS + "/" + Downloads.FOLDER + "/");
            values.put(PENDING, 1);
            Uri result = app.getContentResolver().insert(DOWNLOADS, values);
            if (result == null) throw new IOException();
            return result;
        }

        // Read the row after a crash too. A non-null name means the publication
        // already committed. Never write, delete or issue another copy in that case.
        static String publishedName(Context app, Uri target) throws IOException {
            if (!target.toString().startsWith(DOWNLOADS.toString() + "/")) throw new IOException();
            try (Cursor rows = app.getContentResolver().query(target,
                    new String[]{PENDING, TITLE, OWNER}, null, null, null)) {
                if (rows == null) throw new IOException();
                if (!rows.moveToFirst()) throw new FileNotFoundException();
                if (!app.getPackageName().equals(rows.getString(2)) || rows.isNull(1)) throw new IOException();
                return rows.getInt(0) == 0 ? rows.getString(1) : null;
            }
        }

        static OutputStream openEmpty(Context app, Uri target) throws IOException {
            if (publishedName(app, target) != null) throw new IOException();
            // "rw" deliberately avoids truncating an existing file. Even the pending
            // row we allocated must still be empty when its turn to copy arrives.
            ParcelFileDescriptor fd = app.getContentResolver().openFileDescriptor(target, "rw");
            if (fd == null) throw new IOException();
            if (fd.getStatSize() != 0) {
                fd.close();
                throw new IOException();
            }
            return new ParcelFileDescriptor.AutoCloseOutputStream(fd);
        }

        static void publish(Context app, Uri target) throws IOException {
            if (publishedName(app, target) != null) throw new IOException();
            ContentValues values = new ContentValues();
            values.put(PENDING, 0);
            if (app.getContentResolver().update(target, values, PENDING + "=1", null) != 1) {
                throw new IOException();
            }
        }

        static void discard(Context app, Uri target) {
            try {
                if (publishedName(app, target) != null) return;
                ContentResolver resolver = app.getContentResolver();
                resolver.delete(target, PENDING + "=1 AND " + OWNER + "=?",
                        new String[]{app.getPackageName()});
            } catch (RuntimeException | IOException inaccessible) {
                // Leave unverifiable rows alone. Android expires abandoned pending items.
            }
        }
    }
}
