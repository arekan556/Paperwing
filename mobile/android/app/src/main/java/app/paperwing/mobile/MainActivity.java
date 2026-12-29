package app.paperwing.mobile;

import android.Manifest;
import android.app.Activity;
import android.app.AlertDialog;
import android.app.DownloadManager;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.graphics.Insets;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.Gravity;
import android.view.View;
import android.view.WindowInsets;
import android.view.inputmethod.InputMethodManager;
import android.widget.FrameLayout;
import android.widget.Toast;
import android.window.OnBackInvokedCallback;
import android.window.OnBackInvokedDispatcher;

import java.util.Collections;
import java.util.List;
import java.util.function.Consumer;
import java.util.function.Supplier;

import static android.view.ViewGroup.LayoutParams.MATCH_PARENT;

public final class MainActivity extends Activity {
    private static final int WRITE_REQUEST = 70;
    private final Handler main = new Handler(Looper.getMainLooper());
    private final Runnable poll = () -> refresh(false);
    private Downloads downloads;
    private FrameLayout content;
    private Home home;
    private NetworkWatch network;
    private DraftPage draft;
    private boolean visible, refreshing, scheduled, refreshCompleted, serviceError;
    private List<Core.Link> pendingPermission;
    private DraftPage permissionDraft;
    private Back back;
    Ui ui;
    List<Downloads.Task> tasks = Collections.emptyList();

    @SuppressWarnings("deprecation") // Explicit edge-to-edge layout is needed on API 30–34.
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        downloads = Downloads.get(this);
        ui = new Ui(this);
        FrameLayout sky = ui.sky();
        if (Build.VERSION.SDK_INT >= 30) {
            if (Build.VERSION.SDK_INT < 35) getWindow().setDecorFitsSystemWindows(false);
            sky.setOnApplyWindowInsetsListener((view, insets) -> {
                Insets safe = insets.getInsets(WindowInsets.Type.systemBars()
                        | WindowInsets.Type.displayCutout() | WindowInsets.Type.ime());
                view.setPadding(safe.left, safe.top, safe.right, safe.bottom);
                return WindowInsets.CONSUMED;
            });
        }
        if (Build.VERSION.SDK_INT >= 33) {
            setRecentsScreenshotEnabled(false);
            back = new Back(this);
        }
        content = new FrameLayout(this) {
            @Override protected void onMeasure(int width, int height) {
                int capped = Math.min(MeasureSpec.getSize(width), ui.dp(680));
                super.onMeasure(MeasureSpec.makeMeasureSpec(capped, MeasureSpec.EXACTLY), height);
            }
        };
        sky.addView(content, new FrameLayout.LayoutParams(MATCH_PARENT, MATCH_PARENT, Gravity.CENTER_HORIZONTAL));
        setContentView(sky);
        home = new Home(this, state == null ? 0 : state.getInt("filter", 0));
        display(home.page);
        if (state != null) {
            String text = state.getString("draft");
            if (text != null) compose(text, state.getBoolean("collapsed"), state);
        } else if ((getIntent().getFlags() & Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY) == 0) {
            incoming(getIntent());
        }
        setIntent(new Intent(Intent.ACTION_MAIN));
    }

    @Override protected void onSaveInstanceState(Bundle state) {
        super.onSaveInstanceState(state);
        state.putInt("filter", home.filter);
        if (draft != null) draft.save(state);
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        incoming(intent);
        setIntent(new Intent(Intent.ACTION_MAIN));
    }

    @SuppressWarnings("deprecation")
    private void incoming(Intent intent) {
        if (intent == null) return;
        String action = intent.getAction();
        try {
            if (Intent.ACTION_VIEW.equals(action)) {
                StringBuilder links = new StringBuilder();
                for (Core.Link link : Core.deepLinks(intent.getDataString())) {
                    append(links, link.url);
                }
                receiveLinks(links.toString());
            } else if (Intent.ACTION_SEND.equals(action) || Intent.ACTION_SEND_MULTIPLE.equals(action)) {
                String type = intent.getType();
                if (type == null || !"text/plain".equalsIgnoreCase(type.split(";", 2)[0].trim())) {
                    throw new IllegalArgumentException();
                }
                StringBuilder text = new StringBuilder();
                Bundle extras = intent.getExtras();
                Object value = extras == null ? null : extras.get(Intent.EXTRA_TEXT);
                if (value instanceof CharSequence) append(text, (CharSequence) value);
                else if (value instanceof List<?>) {
                    for (Object part : (List<?>) value) {
                        if (part instanceof CharSequence) append(text, (CharSequence) part);
                    }
                } else if (value instanceof CharSequence[]) {
                    for (CharSequence part : (CharSequence[]) value) append(text, part);
                }
                if (text.length() == 0) append(text, clipText(intent.getClipData()));
                Core.Draft parsed = Core.fromText(text.toString());
                if (parsed.links.isEmpty()) throw new IllegalArgumentException();
                // Drop share captions and invalid links; never forward implicit clip grants.
                StringBuilder links = new StringBuilder();
                for (Core.Link link : parsed.links) append(links, link.url);
                receiveLinks(links.toString());
                if (parsed.invalid > 0) toast("已忽略不支持的链接");
            }
        } catch (RuntimeException invalid) {
            toast("未接收链接，请分享 1 至 20 条有效的 HTTPS 文件直链");
        }
    }

    private void receiveLinks(String incoming) {
        if (draft == null || draft.submitting()) {
            compose(incoming, true);
            return;
        }
        Bundle saved = new Bundle();
        draft.save(saved);
        String original = saved.getString("draft");
        try {
            String combined = Core.mergeIncoming(original, incoming);
            if (combined.equals(original)) {
                toast("链接已在当前列表中，已保留原来的选择");
                return;
            }
            // A replacement page invalidates any pending permission callback.
            // Never start a revised group without another explicit confirmation.
            compose(combined, saved.getBoolean("collapsed"), saved);
            toast("已合并到当前列表，请核对后开始下载");
        } catch (IllegalArgumentException full) {
            toast("当前草稿已保留。请先处理这批链接，再分享新链接");
        }
    }

    static String clipText(ClipData clip) {
        StringBuilder result = new StringBuilder();
        if (clip != null) {
            for (int i = 0; i < clip.getItemCount(); i++) {
                append(result, clip.getItemAt(i).getText());
            }
        }
        return result.toString();
    }

    private static void append(StringBuilder to, CharSequence value) {
        if (value == null || value.length() == 0) return;
        if (to.length() != 0) to.append('\n');
        if (value.length() > Core.MAX_TEXT - to.length()) throw new IllegalArgumentException();
        to.append(value);
    }

    @Override protected void onResume() {
        super.onResume();
        visible = true;
        network = new NetworkWatch(this, main, home);
        refresh(true);
    }

    @Override protected void onPause() {
        visible = false;
        if (network != null) network.stop();
        network = null;
        main.removeCallbacks(poll);
        super.onPause();
    }

    @Override protected void onDestroy() {
        main.removeCallbacksAndMessages(null);
        if (back != null) back.enabled(false);
        super.onDestroy();
    }

    private boolean alive() {
        return !isFinishing() && !isDestroyed();
    }

    private void refresh(boolean completed) {
        main.removeCallbacks(poll);
        if (!visible) return;
        if (refreshing) {
            scheduled = true;
            refreshCompleted |= completed;
            return;
        }
        refreshing = true;
        Downloads.WORKER.execute(() -> {
            try {
                List<Downloads.Task> result = downloads.refresh(completed);
                main.post(() -> refreshed(result));
            } catch (RuntimeException failure) {
                main.post(() -> refreshed(null));
            }
        });
    }

    private void refreshed(List<Downloads.Task> result) {
        if (!alive()) return;
        refreshing = false;
        boolean running = false, transferring = false;
        if (result != null) {
            serviceError = false;
            tasks = result;
            for (Downloads.Task task : result) {
                if (!task.active()) continue;
                running = true;
                if (!task.waiting()) transferring = true;
            }
            home.update();
            if (draft != null) draft.sync();
        } else {
            if (!serviceError) toast("无法读取任务，请检查系统下载管理器");
            serviceError = true;
        }
        if (!visible) return;
        if (scheduled) {
            boolean all = refreshCompleted;
            scheduled = refreshCompleted = false;
            refresh(all);
        } else if (running || serviceError) {
            // Only this foreground timer queries DownloadManager. Network events
            // update the displayed reason without triggering any new poll.
            main.postDelayed(poll, serviceError ? 4500 : transferring ? 1600 : 4000);
        }
    }

    private <T> void operation(Supplier<T> work, Consumer<T> finished, Runnable failed) {
        Downloads.WORKER.execute(() -> {
            try {
                T result = work.get();
                main.post(() -> {
                    if (!alive()) return;
                    finished.accept(result);
                    refresh(false);
                });
            } catch (RuntimeException error) {
                main.post(() -> {
                    if (!alive()) return;
                    toast("操作失败，请检查系统下载管理器和存储空间");
                    failed.run();
                    refresh(false);
                });
            }
        });
    }

    void compose(String source, boolean collapsed) {
        compose(source, collapsed, null);
    }

    private void compose(String source, boolean collapsed, Bundle state) {
        pendingPermission = null;
        permissionDraft = null;
        draft = new DraftPage(this, source, collapsed, state);
        display(draft.page);
        if (back != null) back.enabled(true);
    }

    void closeDraft() {
        pendingPermission = null;
        permissionDraft = null;
        draft = null;
        display(home.page);
        if (back != null) back.enabled(false);
    }

    private void display(View page) {
        if (content.getWindowToken() != null) {
            getSystemService(InputMethodManager.class).hideSoftInputFromWindow(content.getWindowToken(), 0);
        }
        content.removeAllViews();
        content.addView(page, MATCH_PARENT, MATCH_PARENT);
    }

    @SuppressWarnings("deprecation")
    @Override public void onBackPressed() {
        if (draft != null) closeDraft();
        else super.onBackPressed();
    }

    private static final class Back {
        private final OnBackInvokedDispatcher dispatcher;
        private final OnBackInvokedCallback callback;
        private boolean registered;

        Back(MainActivity activity) {
            dispatcher = activity.getOnBackInvokedDispatcher();
            callback = activity::closeDraft;
        }

        void enabled(boolean value) {
            if (registered == value) return;
            registered = value;
            if (value) dispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT, callback);
            else dispatcher.unregisterOnBackInvokedCallback(callback);
        }
    }

    void submit(List<Core.Link> links, DraftPage origin) {
        if (origin != draft || pendingPermission != null || links.isEmpty()) return;
        if (Build.VERSION.SDK_INT <= 28
                && checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) != PackageManager.PERMISSION_GRANTED) {
            new AlertDialog.Builder(this)
                    .setTitle("允许保存到下载目录吗？")
                    .setMessage("Android 8 和 9 需要存储权限才能写入共享的“下载/Paperwing”文件夹。拒绝后不会开始下载。")
                    .setNegativeButton("取消", null)
                    .setPositiveButton("继续", (dialog, which) -> {
                        if (origin != draft) return;
                        pendingPermission = links;
                        permissionDraft = origin;
                        requestPermissions(new String[]{Manifest.permission.WRITE_EXTERNAL_STORAGE}, WRITE_REQUEST);
                    }).show();
            return;
        }
        enqueue(links, origin);
    }

    @Override public void onRequestPermissionsResult(int code, String[] permissions, int[] result) {
        super.onRequestPermissionsResult(code, permissions, result);
        if (code != WRITE_REQUEST || pendingPermission == null) return;
        List<Core.Link> links = pendingPermission;
        DraftPage origin = permissionDraft;
        pendingPermission = null;
        permissionDraft = null;
        if (result.length == 1 && result[0] == PackageManager.PERMISSION_GRANTED && origin == draft) {
            enqueue(links, origin);
        } else {
            toast("未获得存储权限，下载尚未开始");
        }
    }

    private void enqueue(List<Core.Link> links, DraftPage origin) {
        if (origin != null) origin.busy(true);
        operation(() -> downloads.enqueue(links), result -> {
            if (!result.message.isEmpty()) toast(result.message);
            if (origin != draft) return;
            if (origin != null && result.failed != 0) {
                origin.busy(false);
                return;
            }
            if (origin != null) closeDraft();
            home.choose(0);
        }, () -> {
            if (origin != null && draft == origin) origin.busy(false);
        });
    }

    void act(Downloads.Task task) {
        if (task.legacyTransfer() || task.folderOnly()) {
            folder();
        } else if (task.active()) {
            if (!task.canCancel()) return;
            String cancel = task.state == Downloads.SAVING ? "取消保存" : "取消下载";
            new AlertDialog.Builder(this)
                    .setTitle(cancel + "？")
                    .setMessage(task.name + "\n\n将清理本次任务的临时数据，稍后可重新下载。")
                    .setNegativeButton("继续", null)
                    .setPositiveButton(cancel, (d, i) ->
                            operation(() -> downloads.cancel(task.id), this::toast, () -> {})).show();
        } else if (task.complete()) {
            operation(() -> downloads.open(task.id), intent -> {
                if (intent == null) toast("无法打开文件，请检查下载目录");
                else if (visible && draft == null) launch(intent, "没有可打开此文件的应用");
            }, () -> {});
        } else {
            try {
                submit(Collections.singletonList(Core.parse(task.url)), null);
            } catch (IllegalArgumentException error) {
                toast("原链接无效，请重新添加");
            }
        }
    }

    void forget(Downloads.Task task) {
        new AlertDialog.Builder(this)
                .setTitle("仅移除这条记录？")
                .setMessage(task.name + "\n\n本机文件和系统下载记录都会保留。")
                .setNegativeButton("取消", null)
                .setPositiveButton("移除记录", (d, i) ->
                        operation(() -> downloads.forget(task.id), this::toast, () -> {})).show();
    }

    void folder() {
        launch(new Intent(DownloadManager.ACTION_VIEW_DOWNLOADS), "请在文件管理器中打开 下载 / Paperwing");
    }

    private void launch(Intent intent, String message) {
        try {
            startActivity(intent);
        } catch (ActivityNotFoundException | SecurityException unavailable) {
            toast(message);
        }
    }

    void about() {
        new AlertDialog.Builder(this)
                .setTitle("Paperwing")
                .setMessage("粘贴 HTTPS 文件直链，或在浏览器中点“分享”并选择 Paperwing。每次最多 20 条。"
                        + "\n\nAndroid 在后台下载。应用会先检查文件，再保存到“下载 / Paperwing”。保存时需要一份额外空间，完成后自动清理临时文件。同名文件会自动改名。"
                        + "\n\n无需登录。应用只在你点“粘贴”时读取剪贴板。链接仅用于本机任务与系统下载管理器，"
                        + "请勿分享包含私人参数的截图。移除应用记录会保留文件和系统下载记录。")
                .setPositiveButton("知道了", null).show();
    }

    void toast(String message) {
        // System toasts on Android 8/9 can obscure the confirmation button.
        // Keep its touch protection enabled and show draft feedback inline.
        if (draft != null && !draft.submitting()) draft.inform(message);
        else Toast.makeText(this, message, Toast.LENGTH_LONG).show();
    }
}
