package app.paperwing.mobile;

import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.DashPathEffect;
import android.graphics.LinearGradient;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.RadialGradient;
import android.graphics.Shader;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.RippleDrawable;
import android.text.Layout;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.ImageButton;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.TextView;

import static android.view.ViewGroup.LayoutParams.*;

/** Shared native controls. Dimensions use dp, text and touch targets grow with font scale. */
final class Ui {
    static final int INK = 0xFF122A50, MUTED = 0xFF415E80, BLUE = 0xFF0E50CB,
            GREEN = 0xFF00705D, RED = 0xFFB02D46, WHITE = Color.WHITE;
    private final Context context;
    private final float density;

    Ui(Context context) {
        this.context = context;
        density = context.getResources().getDisplayMetrics().density;
    }

    int dp(int value) {
        return Math.round(value * density);
    }

    LinearLayout box(boolean row) {
        LinearLayout box = new LinearLayout(context);
        box.setOrientation(row ? LinearLayout.HORIZONTAL : LinearLayout.VERTICAL);
        if (row) box.setGravity(Gravity.CENTER_VERTICAL);
        return box;
    }

    LinearLayout.LayoutParams params(int width, int height, float weight) {
        return new LinearLayout.LayoutParams(width, height, weight);
    }

    void add(LinearLayout box, View child, int top) {
        LinearLayout.LayoutParams lp = params(MATCH_PARENT, WRAP_CONTENT, 0);
        lp.topMargin = dp(top);
        box.addView(child, lp);
    }

    TextView text(String value, int size, int color, boolean strong) {
        TextView text = new TextView(context);
        text.setText(value);
        text.setTextColor(color);
        text.setTextSize(size);
        text.setTypeface(Typeface.create("sans-serif", strong ? Typeface.BOLD : Typeface.NORMAL));
        text.setLineSpacing(0, 1.08f);
        return text;
    }

    TextView title(String value) {
        TextView title = text(value, 25, INK, true);
        if (android.os.Build.VERSION.SDK_INT >= 28) title.setAccessibilityHeading(true);
        return title;
    }

    ImageView image(int drawable) {
        ImageView image = new ImageView(context);
        image.setImageResource(drawable);
        image.setImportantForAccessibility(View.IMPORTANT_FOR_ACCESSIBILITY_NO);
        return image;
    }

    GradientDrawable surface(int radius, int stroke, int... colors) {
        GradientDrawable bg = new GradientDrawable();
        if (colors.length == 1) bg.setColor(colors[0]);
        else {
            bg.setOrientation(GradientDrawable.Orientation.TL_BR);
            bg.setColors(colors);
        }
        bg.setCornerRadius(dp(radius));
        if (stroke != 0) bg.setStroke(Math.max(1, dp(1)), stroke);
        return bg;
    }

    void glass(View view) {
        view.setBackground(surface(22, 0xF2FFFFFF, 0xEFFFFFFF, 0xBFF6FAFF));
        view.setElevation(dp(1));
        if (android.os.Build.VERSION.SDK_INT >= 28) {
            view.setOutlineAmbientShadowColor(0xFF416AAF);
            view.setOutlineSpotShadowColor(0xFF416AAF);
        }
    }

    Drawable ripple(Drawable normal, boolean bright) {
        return new RippleDrawable(ColorStateList.valueOf(bright ? 0x4DFFFFFF : 0x27135DE4),
                normal, null);
    }

    Button button(String text, View.OnClickListener action) {
        return style(new Button(context), text, action);
    }

    private Button style(Button button, String text, View.OnClickListener action) {
        button.setAllCaps(false);
        button.setTypeface(Typeface.create("sans-serif-medium", Typeface.NORMAL));
        button.setTextSize(14);
        button.setTextColor(BLUE);
        button.setText(text);
        button.setMinWidth(dp(48));
        button.setMinimumWidth(dp(48));
        button.setMinHeight(dp(48));
        button.setMinimumHeight(dp(48));
        button.setStateListAnimator(null);
        button.setBackground(ripple(surface(14, 0, 0x04FFFFFF), false));
        button.setPadding(dp(12), dp(6), dp(12), dp(6));
        button.setOnClickListener(action);
        return button;
    }

    Button primary(int icon, String label, View.OnClickListener action) {
        // Center the icon and caption as a group, keeping the accessibility label
        // independent of the artwork. Allow wrapping at large font scales.
        Button b = style(new Button(context) {
            private final Drawable symbol = context.getDrawable(icon);

            @Override protected void onDraw(Canvas canvas) {
                super.onDraw(canvas);
                Layout layout = getLayout();
                if (layout == null || layout.getLineCount() == 0) return;
                float start = layout.getLineLeft(0);
                for (int i = 1; i < layout.getLineCount(); i++) {
                    start = Math.min(start, layout.getLineLeft(i));
                }
                int x = getCompoundPaddingLeft() + Math.round(start) - dp(30);
                int y = (getHeight() - dp(22)) / 2;
                symbol.setBounds(x, y, x + dp(22), y + dp(22));
                symbol.draw(canvas);
            }
        }, label, action);
        b.setBackground(ripple(surface(19, 0x4FFFFFFF, 0xFF1682F9, 0xFF175AF0, 0xFF203DD8), true));
        b.setGravity(Gravity.CENTER);
        b.setTextSize(17);
        b.setTypeface(Typeface.DEFAULT_BOLD);
        b.setTextColor(WHITE);
        b.setMinHeight(dp(56));
        b.setPadding(dp(46), dp(10), dp(16), dp(10));
        b.setElevation(dp(3));
        b.setFilterTouchesWhenObscured(true);
        return b;
    }

    void enabled(Button b, boolean enabled) {
        b.setEnabled(enabled);
        b.setAlpha(enabled ? 1f : 0.52f);
    }

    ImageButton icon(int resource, String label, View.OnClickListener action) {
        ImageButton b = new ImageButton(context);
        b.setImageResource(resource);
        b.setContentDescription(label);
        b.setMinimumWidth(dp(48));
        b.setMinimumHeight(dp(48));
        b.setBackground(ripple(surface(16, 0xCFFFFFFF, 0xADFFFFFF, 0x88EBF6FF), false));
        b.setPadding(dp(12), dp(12), dp(12), dp(12));
        b.setOnClickListener(action);
        return b;
    }

    LinearLayout brand(View.OnClickListener folder, View.OnClickListener about) {
        LinearLayout row = box(true);
        row.addView(image(R.drawable.paperwing), dp(44), dp(44));
        TextView brand = text("Paperwing", 25, INK, true);
        brand.setSingleLine();
        brand.setGravity(Gravity.CENTER_VERTICAL | Gravity.START);
        brand.setTypeface(Typeface.create(Typeface.SERIF, Typeface.BOLD_ITALIC));
        brand.setAutoSizeTextTypeUniformWithConfiguration(14, 26, 1, TypedValue.COMPLEX_UNIT_SP);
        brand.setPadding(dp(6), 0, dp(6), 0);
        row.addView(brand, params(0, dp(50), 1));
        row.addView(icon(R.drawable.ic_folder, "打开系统下载目录", folder));
        LinearLayout.LayoutParams lp = params(WRAP_CONTENT, WRAP_CONTENT, 0);
        lp.setMarginStart(dp(8));
        row.addView(icon(R.drawable.ic_info, "使用说明与隐私", about), lp);
        return row;
    }

    FrameLayout sky() {
        return new FrameLayout(context) {
            { setWillNotDraw(false); }
            private final Paint paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            private final Shader[] lights = new Shader[4];

            @Override protected void onSizeChanged(int w, int h, int oldW, int oldH) {
                super.onSizeChanged(w, h, oldW, oldH);
                if (w <= 0 || h <= 0) return;
                lights[0] = new LinearGradient(0, 0, w * 0.3f, h, 0xFFE4F2FF, 0xFFD7E5FF, Shader.TileMode.CLAMP);
                lights[1] = new RadialGradient(0.93f * w, 0.05f * h, w * 0.86f,
                        0xAA86C8FF, 0x0086C8FF, Shader.TileMode.CLAMP);
                lights[2] = new RadialGradient(0.04f * w, 0.85f * h, w * 0.96f,
                        0xA277DDFF, 0x0077DDFF, Shader.TileMode.CLAMP);
                lights[3] = new RadialGradient(w, h * 0.86f, w * 0.91f,
                        0x9FA5B5FF, 0x00A5B5FF, Shader.TileMode.CLAMP);
            }

            @Override protected void onDraw(Canvas c) {
                for (Shader shader : lights) {
                    if (shader == null) continue;
                    paint.setShader(shader);
                    c.drawRect(0, 0, getWidth(), getHeight(), paint);
                }
            }
        };
    }

    /** Paperwing's letter tray and bird, connected by a dotted flight path. */
    View illustration() {
        return new View(context) {
            private final Drawable inbox = context.getDrawable(R.drawable.inbox);
            private final Drawable bird = context.getDrawable(R.drawable.paperwing);
            private final Paint stroke = new Paint(Paint.ANTI_ALIAS_FLAG);
            private final Path path = new Path();
            {
                setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
                stroke.setStyle(Paint.Style.STROKE);
                stroke.setColor(0x8880ACF9);
                stroke.setStrokeWidth(1.8f);
                stroke.setStrokeCap(Paint.Cap.ROUND);
                stroke.setPathEffect(new DashPathEffect(new float[]{3, 6}, 0));
                path.moveTo(73, 84);
                path.cubicTo(3, 57, 75, -6, 99, 43);
                path.cubicTo(110, 68, 73, 62, 99, 36);
                path.cubicTo(113, 21, 137, 21, 150, 28);
            }

            @Override protected void onDraw(Canvas c) {
                float scale = Math.min(getWidth() / 225f, getHeight() / 168f);
                c.save();
                c.translate((getWidth() - scale * 225) / 2, (getHeight() - scale * 168) / 2);
                c.scale(scale, scale);
                c.drawPath(path, stroke);
                inbox.setBounds(62, 48, 163, 149);
                inbox.draw(c);
                bird.setBounds(148, 2, 201, 55);
                bird.draw(c);
                c.restore();
            }
        };
    }
}
