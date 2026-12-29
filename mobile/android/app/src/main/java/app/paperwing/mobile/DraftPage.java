package app.paperwing.mobile;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.Gravity;
import android.view.View;
import android.view.inputmethod.EditorInfo;
import android.widget.Button;
import android.widget.CheckBox;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;

import java.util.ArrayList;
import java.util.HashSet;
import java.util.List;
import java.util.Set;

import static android.view.ViewGroup.LayoutParams.*;
import static app.paperwing.mobile.Ui.*;

/** A draft never schedules a download until the user taps the final button. */
final class DraftPage {
    private final MainActivity activity;
    private final Ui ui;
    private final LinearLayout choices;
    private final EditText input;
    private final TextView summary, notice, feedback;
    private final Button start, select, edit;
    private final Set<String> omitted = new HashSet<>();
    private final Set<String> existing = new HashSet<>();
    private final List<Core.Link> available = new ArrayList<>();
    private final Runnable parse = this::preview;
    private boolean pending, busy;
    final LinearLayout page;

    DraftPage(MainActivity activity, String source, boolean collapsed, Bundle restored) {
        this.activity = activity;
        ui = activity.ui;
        page = ui.box(false);
        ScrollView scroll = new ScrollView(activity);
        scroll.setFillViewport(true);
        LinearLayout body = ui.box(false);
        body.setFocusableInTouchMode(true);
        body.setPadding(ui.dp(16), ui.dp(12), ui.dp(16), ui.dp(14));
        scroll.addView(body);
        page.addView(scroll, ui.params(MATCH_PARENT, 0, 1));
        LinearLayout header = ui.box(true);
        header.addView(ui.icon(R.drawable.ic_back, "返回下载任务", v -> activity.closeDraft()));
        TextView title = ui.title("新建下载");
        title.setPadding(ui.dp(12), 0, 0, 0);
        header.addView(title, ui.params(0, WRAP_CONTENT, 1));
        ui.add(body, header, 0);
        ui.add(body, ui.text("保存到  下载 / Paperwing", 14, MUTED, false), 16);

        LinearLayout sourceCard = ui.box(false);
        ui.glass(sourceCard);
        sourceCard.setPadding(ui.dp(14), ui.dp(6), ui.dp(14), ui.dp(12));
        LinearLayout tools = ui.box(true);
        tools.addView(ui.text("HTTPS 文件直链", 15, INK, true), ui.params(0, WRAP_CONTENT, 1));
        edit = ui.button(collapsed ? "编辑链接" : "粘贴", v -> editOrPaste());
        tools.addView(edit);
        ui.add(sourceCard, tools, 0);
        input = new EditText(activity);
        input.setBackground(ui.surface(13, 0x5592BBF4, 0xC4FFFFFF));
        input.setPadding(ui.dp(12), ui.dp(10), ui.dp(12), ui.dp(10));
        input.setInputType(InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_FLAG_MULTI_LINE
                | InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS | InputType.TYPE_TEXT_VARIATION_URI);
        input.setImeOptions(EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING);
        input.setImportantForAutofill(View.IMPORTANT_FOR_AUTOFILL_NO);
        input.setSaveEnabled(false);
        input.setMaxLines(6);
        input.setMinLines(3);
        input.setGravity(Gravity.START | Gravity.TOP);
        input.setTextSize(15);
        input.setTextColor(INK);
        input.setHintTextColor(MUTED);
        input.setHint("每行一个链接，最多 20 条\nhttps://example.com/file.zip");
        input.setContentDescription("输入 HTTPS 文件直链，每行一个");
        input.setText(source);
        input.setSelection(input.length());
        input.setVisibility(collapsed ? View.GONE : View.VISIBLE);
        ui.add(sourceCard, input, 3);
        notice = ui.text("", 13, MUTED, false);
        ui.add(sourceCard, notice, 6);
        feedback = ui.text("", 13, BLUE, false);
        feedback.setAccessibilityLiveRegion(View.ACCESSIBILITY_LIVE_REGION_POLITE);
        feedback.setVisibility(View.GONE);
        ui.add(sourceCard, feedback, 6);
        ui.add(body, sourceCard, 12);

        LinearLayout tools2 = ui.box(true);
        summary = ui.text("", 16, INK, true);
        tools2.addView(summary, ui.params(0, WRAP_CONTENT, 1));
        select = ui.button("全选", v -> toggleAll());
        tools2.addView(select);
        ui.add(body, tools2, 10);
        choices = ui.box(false);
        ui.glass(choices);
        ui.add(body, choices, 0);
        ui.add(body, ui.text("请核对来源。下载可能使用移动数据。保存时需额外预留一份文件的空间，完成后会清理临时副本。", 13, MUTED, false), 12);
        LinearLayout footer = ui.box(false);
        footer.setPadding(ui.dp(18), ui.dp(8), ui.dp(18), ui.dp(16));
        start = ui.primary(R.drawable.ic_save, "开始下载", v -> {
            List<Core.Link> selected = selected();
            if (!selected.isEmpty() && !pending && !busy) activity.submit(selected, this);
        });
        ui.add(footer, start, 0);
        ui.add(page, footer, 0);

        if (restored != null) {
            ArrayList<Integer> indexes = restored.getIntegerArrayList("unchecked");
            if (indexes != null) {
                try {
                    List<Core.Link> links = Core.fromText(source).links;
                    for (int i : indexes) if (i >= 0 && i < links.size()) omitted.add(links.get(i).url);
                } catch (IllegalArgumentException ignored) {
                    // The editable text is still restored. Preview explains why it's invalid.
                }
            }
        }
        input.addTextChangedListener(new TextWatcher() {
            @Override public void beforeTextChanged(CharSequence s, int a, int b, int c) {}
            @Override public void onTextChanged(CharSequence s, int a, int b, int c) {}
            @Override public void afterTextChanged(Editable text) {
                feedback.setVisibility(View.GONE);
                pending = true;
                ui.enabled(start, false);
                select.setEnabled(false);
                input.removeCallbacks(parse);
                input.postDelayed(parse, 120);
            }
        });
        readExisting();
        preview();
    }

    void save(Bundle state) {
        if (input.length() > Core.MAX_TEXT) return;
        String source = input.getText().toString();
        state.putString("draft", source);
        state.putBoolean("collapsed", input.getVisibility() == View.GONE);
        ArrayList<Integer> unchecked = new ArrayList<>();
        try {
            int i = 0;
            for (Core.Link link : Core.fromText(source).links) {
                if (omitted.contains(link.url)) unchecked.add(i);
                i++;
            }
        } catch (IllegalArgumentException ignored) {
            // Preserve the invalid text so the user can shorten it.
        }
        state.putIntegerArrayList("unchecked", unchecked);
    }

    private boolean readExisting() {
        Set<String> now = new HashSet<>();
        for (Downloads.Task task : activity.tasks) {
            if (task.active() || task.complete()) now.add(task.url);
        }
        if (existing.equals(now)) return false;
        existing.clear();
        existing.addAll(now);
        return true;
    }

    void sync() {
        if (readExisting() && !pending && !busy) preview();
    }

    boolean submitting() {
        return busy;
    }

    void inform(String message) {
        feedback.setText(message);
        feedback.setVisibility(View.VISIBLE);
    }

    void busy(boolean value) {
        busy = value;
        input.setEnabled(!value);
        edit.setEnabled(!value);
        preview();
    }

    private void editOrPaste() {
        if (input.getVisibility() == View.GONE) {
            input.setVisibility(View.VISIBLE);
            edit.setText("粘贴");
            input.requestFocus();
            return;
        }
        try {
            ClipData clip = activity.getSystemService(ClipboardManager.class).getPrimaryClip();
            String text = MainActivity.clipText(clip);
            if (!text.isEmpty()) {
                if (input.length() + text.length() + (input.length() == 0 ? 0 : 1) > Core.MAX_TEXT) {
                    activity.toast("链接内容过长，请分批粘贴");
                    return;
                }
                input.append((input.length() == 0 ? "" : "\n") + text);
                return;
            }
        } catch (RuntimeException ignored) {
            // A provider URI is never dereferenced to obtain text.
        }
        activity.toast("无法读取剪贴板文本，请长按输入框粘贴");
    }

    private List<Core.Link> selected() {
        List<Core.Link> result = new ArrayList<>();
        for (Core.Link link : available) if (!omitted.contains(link.url)) result.add(link);
        return result;
    }

    private void toggleAll() {
        boolean clear = selected().size() == available.size();
        for (Core.Link link : available) {
            if (clear) omitted.add(link.url);
            else omitted.remove(link.url);
        }
        preview();
    }

    private void preview() {
        pending = false;
        available.clear();
        choices.removeAllViews();
        String hint;
        boolean error = false;
        try {
            Core.Draft draft = Core.fromText(input.getText().toString());
            int blocked = 0;
            for (Core.Link link : draft.links) {
                boolean exists = existing.contains(link.url);
                if (exists) blocked++;
                else available.add(link);
                choice(link, exists);
            }
            List<String> messages = new ArrayList<>();
            if (draft.invalid > 0) messages.add("已忽略 " + draft.invalid + " 条无效链接");
            if (draft.duplicates > 0) messages.add("已合并 " + draft.duplicates + " 条重复链接");
            if (blocked > 0) messages.add(blocked + " 项已在任务列表中");
            if (draft.sensitive && input.getVisibility() == View.GONE) {
                messages.add("已隐藏链接参数，可点“编辑链接”查看。");
            }
            if (draft.links.isEmpty() && input.length() > 0) {
                error = true;
                hint = "没有找到有效的 HTTPS 文件直链。";
            } else {
                hint = String.join(" · ", messages);
            }
        } catch (IllegalArgumentException invalid) {
            hint = "一次最多添加 20 条链接，请缩短内容或分批添加。";
            error = true;
        }
        notice.setText(hint);
        notice.setTextColor(error ? RED : MUTED);
        notice.setVisibility(hint.isEmpty() ? View.GONE : View.VISIBLE);
        choices.setVisibility(choices.getChildCount() == 0 ? View.GONE : View.VISIBLE);
        updateButtons();
    }

    private void updateButtons() {
        int n = selected().size();
        summary.setText(choices.getChildCount() == 0 ? "待选文件" : "已选 " + n + " 项");
        summary.setVisibility(choices.getChildCount() == 0 ? View.GONE : View.VISIBLE);
        select.setVisibility(available.size() >= 2 ? View.VISIBLE : View.GONE);
        select.setEnabled(!busy && !pending);
        select.setText(n == available.size() ? "取消全选" : "全选");
        start.setText(busy ? "正在添加…" : n == 0 ? "开始下载" : "开始下载（" + n + "）");
        ui.enabled(start, !busy && !pending && n > 0);
    }

    private void choice(Core.Link link, boolean exists) {
        if (choices.getChildCount() > 0) {
            View divider = new View(activity);
            divider.setBackgroundColor(0x3293B8E9);
            choices.addView(divider, MATCH_PARENT, ui.dp(1));
        }
        LinearLayout row = ui.box(true);
        row.setPadding(ui.dp(6), ui.dp(10), ui.dp(12), ui.dp(10));
        row.setMinimumHeight(ui.dp(68));
        CheckBox check = new CheckBox(activity);
        check.setMinWidth(ui.dp(42));
        check.setChecked(!exists && !omitted.contains(link.url));
        check.setEnabled(!exists && !busy);
        check.setContentDescription(link.name + "，" + link.host + (exists ? "，已添加" : ""));
        check.setOnCheckedChangeListener((button, checked) -> {
            if (checked) omitted.remove(link.url);
            else omitted.add(link.url);
            updateButtons();
        });
        row.addView(check);
        LinearLayout labels = ui.box(false);
        labels.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
        ui.add(labels, ui.text(link.name, 15, exists ? MUTED : INK, true), 0);
        ui.add(labels, ui.text(link.host + (exists ? "  ·  已添加" : ""), 13, MUTED, false), 3);
        row.addView(labels, ui.params(0, WRAP_CONTENT, 1));
        if (!exists && !busy) {
            row.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
            row.setOnClickListener(v -> check.performClick());
            row.setBackground(ui.ripple(ui.surface(16, 0, 0x01FFFFFF), false));
        }
        ui.add(choices, row, 0);
    }
}
