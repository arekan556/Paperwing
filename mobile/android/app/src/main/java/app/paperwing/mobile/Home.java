package app.paperwing.mobile;

import android.content.res.ColorStateList;
import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.HorizontalScrollView;
import android.widget.LinearLayout;
import android.widget.ListView;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.text.DateFormat;
import java.util.ArrayList;
import java.util.Date;
import java.util.List;
import java.util.Locale;

import static android.view.ViewGroup.LayoutParams.*;
import static app.paperwing.mobile.Ui.*;

final class Home extends BaseAdapter {
    private static final String[] TABS = {"全部", "下载中", "已完成", "已停止"};
    private static final String[] EMPTY = {"还没有下载任务", "没有正在下载的任务", "还没有已完成的任务", "没有已停止的任务"};
    private final MainActivity activity;
    private final Ui ui;
    private final ListView list;
    private final TextView count, emptyTitle, emptyHelp;
    private final View empty;
    private final Button[] tabs = new Button[TABS.length];
    private final List<Downloads.Task> visible = new ArrayList<>();
    private final DateFormat time = DateFormat.getDateTimeInstance(
            DateFormat.SHORT, DateFormat.SHORT, Locale.SIMPLIFIED_CHINESE);
    final LinearLayout page;
    int filter;
    private int shownFilter = -1;
    private Core.Connection network = Core.Connection.UNKNOWN;
    private long mobileLimit = -1;

    Home(MainActivity activity, int filter) {
        this.activity = activity;
        this.ui = activity.ui;
        this.filter = filter;
        page = ui.box(false);
        list = new ListView(activity);
        list.setDivider(null);
        list.setSelector(new ColorDrawable(Color.TRANSPARENT));
        list.setClipToPadding(false);
        list.setPadding(ui.dp(16), ui.dp(12), ui.dp(16), ui.dp(12));
        list.setVerticalScrollBarEnabled(false);
        LinearLayout header = ui.box(false);
        ui.add(header, ui.brand(v -> activity.folder(), v -> activity.about()), 0);

        LinearLayout heading = ui.box(true);
        heading.addView(ui.title("下载任务"), ui.params(0, WRAP_CONTENT, 1));
        count = ui.text("", 14, MUTED, false);
        heading.addView(count);
        ui.add(header, heading, 22);

        HorizontalScrollView scroll = new HorizontalScrollView(activity);
        scroll.setFillViewport(true);
        scroll.setHorizontalScrollBarEnabled(false);
        scroll.setBackground(ui.surface(17, 0xDBFFFFFF, 0x6EFFFFFF, 0x66E4EFFF));
        LinearLayout selectors = ui.box(true);
        selectors.setPadding(ui.dp(3), ui.dp(3), ui.dp(3), ui.dp(3));
        for (int i = 0; i < TABS.length; i++) {
            final int index = i;
            tabs[i] = ui.button(TABS[i], v -> choose(index));
            tabs[i].setPadding(ui.dp(10), ui.dp(4), ui.dp(10), ui.dp(4));
            tabs[i].setSingleLine();
            selectors.addView(tabs[i], ui.params(WRAP_CONTENT, WRAP_CONTENT, 1));
        }
        scroll.addView(selectors);
        ui.add(header, scroll, 12);
        header.setPadding(0, 0, 0, ui.dp(14));
        list.addHeaderView(header, null, false);

        LinearLayout emptyWrap = ui.box(false);
        LinearLayout panel = ui.box(false);
        panel.setGravity(Gravity.CENTER);
        int height = activity.getResources().getConfiguration().screenHeightDp;
        panel.setMinimumHeight(ui.dp(Math.min(398, Math.max(0, height - 402))));
        panel.setPadding(ui.dp(20), ui.dp(26), ui.dp(20), ui.dp(36));
        ui.glass(panel);
        panel.addView(ui.illustration(), MATCH_PARENT, ui.dp(162));
        emptyTitle = ui.text("", 19, INK, true);
        emptyTitle.setGravity(Gravity.CENTER);
        ui.add(panel, emptyTitle, 4);
        emptyHelp = ui.text("", 14, MUTED, false);
        emptyHelp.setLineSpacing(ui.dp(3), 1f);
        emptyHelp.setGravity(Gravity.CENTER);
        ui.add(panel, emptyHelp, 9);
        ui.add(emptyWrap, panel, 0);
        empty = emptyWrap;
        list.setAdapter(this);
        page.addView(list, ui.params(MATCH_PARENT, 0, 1));
        LinearLayout footer = ui.box(false);
        footer.setPadding(ui.dp(18), ui.dp(8), ui.dp(18), ui.dp(16));
        ui.add(footer, ui.primary(R.drawable.ic_plus, "新建下载", v -> activity.compose("", false)), 0);
        ui.add(page, footer, 0);
        choose(filter);
    }

    void choose(int index) {
        filter = index;
        for (int i = 0; i < tabs.length; i++) {
            boolean active = filter == i;
            Button tab = tabs[i];
            tab.setSelected(active);
            tab.setTextColor(active ? BLUE : MUTED);
            tab.setBackground(ui.ripple(ui.surface(14, 0, active ? WHITE : 0x01FFFFFF), false));
        }
        update();
        list.setSelection(0);
    }

    void update() {
        List<Downloads.Task> next = new ArrayList<>();
        for (Downloads.Task task : activity.tasks) {
            int status = task.active() ? 1 : task.complete() ? 2 : 3;
            if (filter == 0 || filter == status) next.add(task);
        }
        boolean changed = filter != shownFilter || visible.size() != next.size();
        for (int i = 0; !changed && i < next.size(); i++) {
            changed = visible.get(i).id != next.get(i).id;
        }
        visible.clear();
        visible.addAll(next);
        if (!changed) {
            updateAttachedRows();
            return;
        }
        shownFilter = filter;
        count.setText("共 " + visible.size() + " 项");
        emptyTitle.setText(EMPTY[filter]);
        emptyHelp.setText(filter == 0
                ? "粘贴 HTTPS 文件直链\n也可以从浏览器分享给 Paperwing"
                : filter == 1 ? "新建下载后，可以在这里查看进度。"
                : filter == 2 ? "文件完成下载后，会出现在这里。"
                : "已取消和下载失败的任务会出现在这里。");
        notifyDataSetChanged();
    }

    void networkChanged(Core.Connection connection, long limit) {
        if (network == connection && mobileLimit == limit) return;
        network = connection;
        mobileLimit = limit;
        updateAttachedRows();
    }

    // A progress or connectivity change is not a structural list change.
    // Keep scroll position, accessibility focus and the existing touch targets.
    private void updateAttachedRows() {
        int first = list.getFirstVisiblePosition() - list.getHeaderViewsCount();
        for (int i = 0; i < list.getChildCount(); i++) {
            int position = first + i;
            if (position < 0 || position >= visible.size()) continue;
            Object tag = list.getChildAt(i).getTag();
            if (tag instanceof Row) ((Row) tag).show(visible.get(position));
        }
    }

    private static void label(TextView view, String value) {
        if (!TextUtils.equals(view.getText(), value)) view.setText(value);
    }

    @Override public boolean areAllItemsEnabled() { return false; }
    @Override public boolean isEnabled(int position) { return false; }
    @Override public boolean hasStableIds() { return true; }
    @Override public int getCount() { return Math.max(1, visible.size()); }
    @Override public int getViewTypeCount() { return 2; }
    @Override public int getItemViewType(int position) { return visible.isEmpty() ? 0 : 1; }
    @Override public Downloads.Task getItem(int position) {
        return visible.isEmpty() ? null : visible.get(position);
    }
    @Override public long getItemId(int position) {
        return visible.isEmpty() ? 0 : visible.get(position).id;
    }

    @Override public View getView(int position, View reusable, ViewGroup parent) {
        if (visible.isEmpty()) return empty;
        Row row = reusable == null ? new Row() : (Row) reusable.getTag();
        row.show(visible.get(position));
        return row.outer;
    }

    private final class Row {
        final LinearLayout outer = ui.box(false);
        final TextView suffix = ui.text("", 12, BLUE, true);
        final TextView file = ui.text("", 16, INK, true);
        final TextView host = ui.text("", 13, MUTED, false);
        final TextView status = ui.text("", 14, BLUE, true);
        final TextView size = ui.text("", 13, MUTED, false);
        final TextView detail = ui.text("", 14, RED, false);
        final ProgressBar progress = new ProgressBar(activity, null,
                android.R.attr.progressBarStyleHorizontal);
        final Button forget, action;
        Downloads.Task current;
        Core.Hold previousHold;

        Row() {
            outer.setTag(this);
            outer.setPadding(0, 0, 0, ui.dp(12));
            LinearLayout card = ui.box(false);
            ui.glass(card);
            card.setPadding(ui.dp(16), ui.dp(16), ui.dp(16), ui.dp(10));
            LinearLayout row = ui.box(true);
            suffix.setGravity(Gravity.CENTER);
            suffix.setSingleLine();
            suffix.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            suffix.setAutoSizeTextTypeUniformWithConfiguration(8, 13, 1, android.util.TypedValue.COMPLEX_UNIT_SP);
            row.addView(suffix, ui.dp(46), ui.dp(46));
            LinearLayout title = ui.box(false);
            title.setPadding(ui.dp(12), 0, 0, 0);
            file.setMaxLines(2);
            file.setEllipsize(TextUtils.TruncateAt.END);
            host.setSingleLine();
            host.setEllipsize(TextUtils.TruncateAt.MIDDLE);
            ui.add(title, file, 0);
            ui.add(title, host, 3);
            row.addView(title, ui.params(0, WRAP_CONTENT, 1));
            ui.add(card, row, 0);
            progress.setProgressTintList(ColorStateList.valueOf(0xFF236BFA));
            progress.setProgressBackgroundTintList(ColorStateList.valueOf(0xFFD3E4FF));
            progress.setMax(100);
            LinearLayout.LayoutParams lp = ui.params(MATCH_PARENT, ui.dp(9), 0);
            lp.topMargin = ui.dp(12);
            card.addView(progress, lp);
            ui.add(card, status, 9);
            ui.add(card, size, 2);
            ui.add(card, detail, 5);
            LinearLayout controls = ui.box(true);
            controls.setGravity(Gravity.END | Gravity.CENTER_VERTICAL);
            forget = ui.button("移除记录", v -> activity.forget(current));
            forget.setTextColor(MUTED);
            controls.addView(forget, ui.params(0, WRAP_CONTENT, 1));
            action = ui.button("", v -> activity.act(current));
            action.setBackground(ui.ripple(ui.surface(14, 0, 0xB7DBEAFF), false));
            controls.addView(action, ui.params(0, WRAP_CONTENT, 1));
            ui.add(card, controls, 9);
            ui.add(outer, card, 0);
        }

        void show(Downloads.Task task) {
            Core.Hold hold = task.hold(network, mobileLimit);
            Downloads.Task old = current;
            current = task;
            boolean rebind = old == null || old.id != task.id || old.state != task.state
                    || old.created != task.created || !old.name.equals(task.name)
                    || !old.url.equals(task.url) || !old.detail.equals(task.detail) || hold != previousHold;
            previousHold = hold;
            if (!rebind && old.downloaded == task.downloaded && old.total == task.total) return;
            boolean active = task.active();
            int pct = Core.percent(task.downloaded, task.total);
            boolean measured = active && pct >= 0 && (hold == null || task.downloaded > 0);
            progress.setVisibility(measured ? View.VISIBLE : View.GONE);
            if (measured && progress.getProgress() != pct) progress.setProgress(pct);
            String title = hold == null ? task.status() : hold.title;
            label(status, title + (measured ? "  ·  " + pct + "%" : ""));
            String amount = active ? Core.progressText(task.downloaded, task.total, hold != null)
                    : (task.complete() ? Core.bytes(task.downloaded) + "   ·   " : "")
                    + time.format(new Date(task.created));
            label(size, amount);
            size.setVisibility(amount.isEmpty() ? View.GONE : View.VISIBLE);
            if (!rebind) return;
            int dot = task.name.lastIndexOf('.');
            String ext = dot < 0 ? "" : task.name.substring(dot + 1).toUpperCase(Locale.ROOT);
            if (!ext.matches("[0-9A-Z]{1,4}")) ext = "FILE";
            suffix.setText(ext);
            int color = ext.matches("ZIP|7Z|RAR|TAR|GZ") ? 0xFFAB5500 :
                    ext.matches("MP4|MOV|MKV|WEBM") ? 0xFF6339BE :
                    ext.matches("MP3|FLAC|WAV|PDF") ? 0xFFB02B5E :
                    ext.matches("JPG|JPEG|PNG|WEBP|HEIC") ? GREEN : BLUE;
            suffix.setBackground(ui.surface(14, 0xCCFFFFFF, 0x17FFFFFF & color, 0x2CFFFFFF & color));
            suffix.setTextColor(color);
            file.setText(task.name);
            host.setText(task.host());
            status.setTextColor(task.complete() ? GREEN : active ? BLUE
                    : task.state == Downloads.CANCELED ? MUTED : RED);
            String advice = hold == null ? task.detail : hold.advice;
            label(detail, advice);
            detail.setVisibility(advice.isEmpty() ? View.GONE : View.VISIBLE);
            detail.setTextColor(active || task.complete() ? MUTED : RED);
            forget.setVisibility(active ? View.GONE : View.VISIBLE);
            forget.setContentDescription("移除记录，" + task.name);
            action.setText(task.folderOnly() ? "查看下载目录" : task.complete() ? "打开" : !active ? "重试"
                    : task.legacyTransfer() ? "在系统中管理" : !task.canCancel() ? task.status()
                    : task.state == Downloads.SAVING ? "取消保存" : "取消下载");
            ui.enabled(action, task.canCancel());
            action.setContentDescription(action.getText() + "，" + task.name);
        }
    }
}
