//! Settings share a draft until Save. Dragging the material control updates the
//! background directly, without touching downloads or committing the profile.
use super::*;
use crate::model::Effects;
#[cfg(windows)]
use crate::sound::Cue;
use std::time::Instant;

pub(super) struct Editor {
    pub(super) percent: u8,
    pub(super) sounds: bool,
    pub(super) effects: Effects,
    preview: Preview,
}

const RETURN_DELAY: Duration = Duration::from_millis(440);
const CARD_TOP: f32 = 5.;
pub(super) const STRIP_TOP: f32 = CARD_TOP + 39.;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Press {
    Track,
    Endpoint,
}

#[derive(Default)]
struct Preview {
    pointer: Option<Press>,
    keys: u8,
    delay: Option<gpui::Task<()>>,
    fade: motion::Tween,
    hidden: f32,
    was_active: bool,
}

impl Preview {
    fn held(&self) -> bool {
        self.pointer.is_some() || self.keys != 0
    }

    fn previewing(&self) -> bool {
        self.held() || self.delay.is_some()
    }

    fn advance(&mut self, active: bool, animate: bool, now: Instant) -> bool {
        if self.was_active && !active {
            // The platform can lose pointer capture or key-up on deactivation.
            *self = Self::default();
        }
        self.was_active = active;
        let hide = self.previewing();
        let target = if hide { 1. } else { 0. };
        if animate {
            self.fade
                .move_to(target, if hide { 125. } else { 220. }, now);
            self.hidden = self.fade.sample(now).clamp(0., 1.);
        } else {
            self.fade.jump(target);
            self.hidden = target;
        }
        self.hidden != target
    }

    fn release(&mut self, cx: &Context<Desktop>) {
        if self.held() {
            return;
        }
        // A new gesture or dismissal drops this task. No frames are requested
        // while the thumb is stationary or during the quiet period after it.
        self.delay = Some(cx.spawn(async move |this, cx| {
            Timer::after(RETURN_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(a) = &mut this.appearance {
                    a.preview.delay = None;
                    cx.notify();
                }
            });
        }));
    }
}

fn key_mask(key: &str) -> u8 {
    ["left", "right", "down", "up", "home", "end"]
        .iter()
        .position(|&name| name == key)
        .map_or(0, |index| 1 << index)
}

pub(super) fn percent_at(bounds: Bounds<Pixels>, x: Pixels) -> u8 {
    let fraction = (x - bounds.left()) / bounds.size.width.max(px(1.));
    (fraction.clamp(0., 1.) * 100.).round() as u8
}

/// The bounds run from the center of the thumb at 0% to its center at 100%.
pub(super) fn paint_track(bounds: Bounds<Pixels>, percent: u8, held: bool, window: &mut Window) {
    let at = f32::from(percent.min(100)) / 100.;
    let y = bounds.center().y;
    let track = Bounds::new(
        point(bounds.left(), y - px(2.25)),
        size(bounds.size.width, px(4.5)),
    );
    window.paint_quad(fill(track, rgba(0x3969ad33)).corner_radii(px(2.25)));
    let length = bounds.size.width * at;
    if length > px(0.) {
        let active = Bounds::new(track.origin, size(length, track.size.height));
        window.paint_quad(
            fill(active, gradient(90., 0x38a9ff, 0x245bfa))
                .corner_radii(px(2.25).min(length * 0.5)),
        );
    }
    let r = px(if held { 9. } else { 8. });
    let thumb = Bounds::new(
        point(track.left() + length - r, y - r),
        size(r * 2., r * 2.),
    );
    window.paint_shadows(
        thumb,
        r.into(),
        &[
            elevation(0x16417945, 2., 5., 0.),
            elevation(0x339aff51, 0., 2., 0.),
        ],
    );
    window.paint_quad(
        fill(thumb, gradient(167., 0xffffff, 0xd1e7ff))
            .border_widths(px(1. / window.scale_factor()))
            .border_color(rgba(0xfffffffa))
            .corner_radii(r),
    );
}

impl Desktop {
    pub(super) fn transparency(&self) -> u8 {
        self.appearance
            .as_ref()
            .map(|a| a.percent)
            .unwrap_or_else(|| self.store.transparency())
    }

    pub(super) fn showing_appearance(&self) -> bool {
        self.options
            .as_ref()
            .is_some_and(|o| o.page == options::Page::Appearance)
    }

    pub(super) fn prepare_appearance(&mut self) {
        self.appearance = Some(Editor {
            percent: self.transparency(),
            sounds: self.store.sounds_enabled(),
            effects: self.store.settings().extra.effects,
            preview: Preview::default(),
        });
    }

    pub(super) fn tuning(&self) -> bool {
        self.appearance
            .as_ref()
            .is_some_and(|a| a.preview.previewing() || a.preview.hidden > 0.)
    }

    pub(super) fn settings_opacity(&self) -> f32 {
        self.appearance
            .as_ref()
            .map_or(1., |a| 1. - a.preview.hidden)
    }

    /// Sample once before building the sheet so the scrim, blur and controls
    /// always use the same frame, including a reversal halfway through a fade.
    pub(super) fn tuning_opacity(&mut self, window: &Window) -> f32 {
        if !self.showing_appearance() || self.close_prompt.is_some() {
            if self.tuning()
                && let Some(a) = &mut self.appearance
            {
                a.preview = Preview::default();
            }
            return 1.;
        }
        let animate = self.motion_enabled(window);
        let Some(a) = &mut self.appearance else {
            return 1.;
        };
        let preview = &mut a.preview;
        if preview.advance(window.is_window_active(), animate, Instant::now()) {
            self.clock.request(window);
        }
        1. - preview.hidden
    }

    pub(super) fn on_appearance_saved(
        &mut self,
        result: Result<u8, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        if let Some(form) = self.form.as_mut().filter(|form| form.pending.is_some()) {
            if let Err(error) = result {
                form.pending = None;
                form.error = Some(error);
            } else {
                self.dismiss_now(window, cx);
            }
        } else if let Err(error) = result {
            self.message(error, true, cx);
        }
    }

    pub(super) fn appearance_key(
        &mut self,
        key: &str,
        shift: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "enter" => self.submit_form(cx),
            "tab" | "space" if self.tuning() => {}
            _ if key_mask(key) != 0 => {
                if let Some(a) = &mut self.appearance
                    && !self.busy
                {
                    a.preview.keys |= key_mask(key);
                    a.preview.delay = None;
                    let step = if shift { 10 } else { 1 };
                    a.percent = match key {
                        "left" | "down" => a.percent.saturating_sub(step),
                        "right" | "up" => a.percent.saturating_add(step).min(100),
                        "home" => 0,
                        "end" => 100,
                        _ => unreachable!(),
                    };
                    cx.notify();
                }
            }
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    pub(super) fn appearance_key_up(
        &mut self,
        event: &KeyUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mask = key_mask(&event.keystroke.key);
        if let Some(a) = &mut self.appearance
            && a.preview.keys & mask != 0
        {
            a.preview.keys &= !mask;
            a.preview.release(cx);
            cx.stop_propagation();
        }
    }

    fn begin_adjustment(
        &mut self,
        press: Press,
        value: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.motion.closing.is_some() || !self.showing_appearance() {
            return;
        }
        if let Some(a) = &mut self.appearance {
            self.focus.focus(window);
            a.preview.delay = None;
            a.preview.pointer = Some(press);
            a.percent = value;
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn material_track(&self, a: &Editor, cx: &Context<Self>) -> impl IntoElement + use<> {
        let percent = a.percent;
        let held = a.preview.pointer == Some(Press::Track);
        let busy = self.busy;
        let view = cx.weak_entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |mut bounds, hitbox, window, _| {
                // Allow gripping the full thumb even when centered at an endpoint.
                bounds.origin.x += px(8.);
                bounds.size.width -= px(16.);
                paint_track(bounds, percent, held, window);
                if busy {
                    return;
                }
                window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                let down = view.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, w, cx| {
                    if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(w) {
                        let value = percent_at(bounds, event.position.x);
                        let _ = down.update(cx, |this, cx| {
                            this.begin_adjustment(Press::Track, value, w, cx);
                        });
                    }
                });
                // Capture outside the canvas too. The OS captures the mouse for
                // this window on left-down and releases it on left-up.
                let drag = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && event.dragging() {
                        let _ = drag.update(cx, |this, cx| {
                            if let Some(a) = &mut this.appearance
                                && a.preview.pointer == Some(Press::Track)
                            {
                                let value = percent_at(bounds, event.position.x);
                                if value != a.percent {
                                    a.percent = value;
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        let _ = view.update(cx, |this, cx| {
                            if let Some(a) = &mut this.appearance
                                && let Some(press) = a.preview.pointer.take()
                            {
                                if press == Press::Track {
                                    a.percent = percent_at(bounds, event.position.x);
                                }
                                a.preview.release(cx);
                                cx.stop_propagation();
                                cx.notify();
                            }
                        });
                    }
                });
            },
        )
        .w_full()
        .h(px(30.))
    }

    // Keep the track and its readout in one stable layer above the settings
    // hit blocker. Only its own backplate fades in when the sheet fades out.
    pub(super) fn material_slider(&self, cx: &Context<Self>) -> Div {
        let Some(a) = &self.appearance else {
            return div();
        };
        let clarity = f32::from(a.percent) / 100.;
        col()
            .absolute()
            .inset_0()
            .px(px(17.))
            .pt(px(4.))
            .gap(px(4.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(14.))
                    .border_1()
                    .border_color(rgba(0xfffffff0))
                    .bg(glass::tint(156., 0xfafffff0, 0xd3e7ffef))
                    .shadow(vec![
                        elevation(0x134c9a59, 6., 22., -4.),
                        elevation(0x2d57993b, 1., 3., 0.),
                    ])
                    .opacity(a.preview.hidden)
                    .when(a.preview.hidden == 0., |d| d.invisible())
                    .child(glass::crystal(14., clarity)),
            )
            .child(self.material_track(a, cx))
            .child(
                row()
                    .justify_center()
                    .h(px(24.))
                    .when(cfg!(windows), |d| d.font_family("Segoe UI"))
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0x094cce))
                    .child(format!("{}%", a.percent)),
            )
    }

    pub(super) fn appearance_view(&self, cx: &Context<Self>) -> Div {
        let Some(a) = &self.appearance else {
            return div();
        };
        let group = || self.settings_group(16.).py(px(12.));
        let endpoint = |text: &'static str, value| {
            row()
                .id(text)
                .cursor_pointer()
                .text_size(px(12.))
                .h(px(24.))
                .text_color(rgb(if a.percent == value { BLUE } else { 0x526886 }))
                .hover(|d| d.text_color(rgb(BLUE)))
                .child(text)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, w, cx| {
                        this.begin_adjustment(Press::Endpoint, value, w, cx);
                    }),
                )
        };
        let effect = |text: &'static str, enabled: bool, value: fn(&mut Effects) -> &mut bool| {
            row()
                .id(text)
                .h(px(32.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(rgb(0x25456e))
                .hover(|d| d.text_color(rgb(BLUE)))
                .gap(px(9.))
                .child(text)
                .child(self.switch(enabled))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(a) = &mut this.appearance
                        && !this.busy
                    {
                        let flag = value(&mut a.effects);
                        *flag = !*flag;
                        cx.notify();
                    }
                }))
        };
        #[cfg(windows)]
        let sample = |label: &'static str, cue: Cue| {
            row()
                .id(label)
                .gap(px(5.))
                .justify_center()
                .flex_1()
                .h(px(31.))
                .cursor_pointer()
                .rounded_full()
                .bg(glass::clear())
                .border_1()
                .border_color(rgba(0xffffffdc))
                .shadow(glass::soft_shadow())
                .text_size(px(13.))
                .text_color(rgb(0x35577e))
                .hover(|d| d.bg(rgb(WHITE)).text_color(rgb(BLUE)))
                .active(|d| d.bg(rgb(0xd7eaff)))
                .child(icon("play", 14., BLUE))
                .child(label)
                .on_click(move |_, _, _| crate::sound::preview(cue))
        };
        let body = col()
            .px(px(options::GUTTER))
            .pt(px(CARD_TOP))
            .gap(px(16.))
            .child(
                group()
                    .h(px(114.))
                    .justify_between()
                    .child(
                        row()
                            .h(px(24.))
                            .gap(px(8.))
                            .child(icon("material", 18., BLUE))
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("透明度"),
                            )
                            .child(options::muted("拖动滑块预览主窗口")),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(endpoint(
                                if cfg!(windows) {
                                    "高斯模糊"
                                } else {
                                    "低透明度"
                                },
                                0,
                            ))
                            .child(endpoint(
                                if cfg!(windows) {
                                    "液态玻璃"
                                } else {
                                    "高透明度"
                                },
                                100,
                            )),
                    ),
            );
        #[cfg(windows)]
        let body = body.child(
            group()
                .gap(px(15.))
                .child(
                    row()
                        .id("sound-enabled")
                        .h(px(24.))
                        .cursor_pointer()
                        .gap(px(8.))
                        .child(icon("speaker", 18., BLUE))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .flex_1()
                                .child("下载提示音"),
                        )
                        .child(self.switch(a.sounds))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(a) = &mut this.appearance
                                && !this.busy
                            {
                                a.sounds = !a.sounds;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    row()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(GRAY))
                                .mr(px(5.))
                                .child("试听"),
                        )
                        .child(sample("完成", Cue::Complete))
                        .child(sample("失败", Cue::Error)),
                ),
        );
        body.child(
            group().child(
                row()
                    .justify_between()
                    .child(effect("靠近加深蓝色", a.effects.flair, |e| {
                        &mut e.flair
                    }))
                    .child(div().w(px(1.)).h(px(20.)).bg(rgba(0x537ab42d)))
                    .child(effect("折纸花藤", a.effects.flowers, |e| {
                        &mut e.flowers
                    }))
                    .child(div().w(px(1.)).h(px(20.)).bg(rgba(0x537ab42d)))
                    .child(effect("界面动效", a.effects.motion, |e| &mut e.motion)),
            ),
        )
    }

    pub(super) fn appearance_footer(&self, cx: &Context<Self>) -> AnyElement {
        row()
            .flex_1()
            .child(
                row()
                    .id("reset-appearance")
                    .cursor_pointer()
                    .text_size(px(13.))
                    .gap(px(6.))
                    .h(px(30.))
                    .text_color(rgb(0x476382))
                    .hover(|d| d.text_color(rgb(BLUE)))
                    .child(icon("undo", 15., GRAY))
                    .child("恢复默认")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(a) = &mut this.appearance
                            && !this.busy
                        {
                            a.percent = 50;
                            #[cfg(windows)]
                            {
                                a.sounds = true;
                            }
                            a.effects = Effects::default();
                            cx.notify();
                        }
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, Duration, Instant, Press, Preview, key_mask, percent_at, point, px, size};

    #[test]
    fn every_tick_round_trips_and_capture_clamps_outside_the_track() {
        for width in [86., 164.25, 470.] {
            let b = Bounds::new(point(px(43.25), px(20.)), size(px(width), px(30.)));
            for n in 0..=100u8 {
                let x = b.left() + b.size.width * (f32::from(n) / 100.);
                assert_eq!(percent_at(b, x), n);
            }
            assert_eq!(percent_at(b, b.left() - px(500.)), 0);
            assert_eq!(percent_at(b, b.right() + px(500.)), 100);
        }
    }

    #[test]
    fn stationary_drag_and_overlapping_keys_keep_the_sheet_hidden_without_idle_frames() {
        let now = Instant::now();
        let mut p = Preview {
            pointer: Some(Press::Track),
            ..Preview::default()
        };
        assert!(p.advance(true, true, now));
        for ms in [125, 440, 960, 10_000] {
            assert!(!p.advance(true, true, now + Duration::from_millis(ms)));
            assert_eq!(p.hidden, 1.);
        }
        p.keys = key_mask("right") | key_mask("home");
        p.pointer = None;
        p.keys &= !key_mask("home");
        let later = now + Duration::from_secs(11);
        assert!(!p.advance(true, true, later));
        assert_eq!(p.hidden, 1.);
        p.keys &= !key_mask("right");
        assert!(p.advance(true, true, later));
        assert!(!p.advance(true, true, later + Duration::from_millis(230)));
        assert_eq!(p.hidden, 0.);
    }

    #[test]
    fn deactivation_clears_capture_and_reduced_motion_preserves_preview() {
        let mut p = Preview {
            pointer: Some(Press::Endpoint),
            keys: key_mask("end"),
            ..Preview::default()
        };
        let now = Instant::now();
        assert!(!p.advance(true, false, now));
        assert_eq!(p.hidden, 1.);
        assert!(!p.advance(false, false, now));
        assert!(!p.previewing());
        assert_eq!(p.hidden, 0.);
    }
}
