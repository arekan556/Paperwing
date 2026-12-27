//! Settings share a draft until Save. Dragging the material control updates the
//! background directly, without touching downloads or committing the profile.
use super::*;
use crate::sound::Cue;
use gpui_component::slider::{Slider, SliderEvent, SliderState};

pub(super) struct Editor {
    slider: Entity<SliderState>,
    pub(super) percent: u8,
    pub(super) sounds: bool,
}

impl Desktop {
    pub(super) fn transparency(&self) -> u8 {
        self.appearance
            .as_ref()
            .map_or_else(|| self.store.transparency(), |a| a.percent)
    }

    pub(super) fn showing_appearance(&self) -> bool {
        self.options
            .as_ref()
            .is_some_and(|o| o.page == options::Page::Appearance)
    }

    pub(super) fn prepare_appearance(&mut self, cx: &mut Context<Self>) {
        let percent = self.store.transparency();
        let slider = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(f32::from(percent))
        });
        cx.subscribe(&slider, |this, source, SliderEvent::Change(value), cx| {
            if let Some(a) = &mut this.appearance
                && a.slider == source
                && !this.busy
            {
                a.percent = value.start().round().clamp(0., 100.) as u8;
                cx.notify();
            }
        })
        .detach();
        self.appearance = Some(Editor {
            slider,
            percent,
            sounds: self.store.sounds_enabled(),
        });
    }

    fn set_transparency(&mut self, value: u8, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(a) = &mut self.appearance
            && !self.busy
        {
            a.percent = value.min(100);
            a.slider.update(cx, |slider, cx| {
                slider.set_value(f32::from(a.percent), window, cx)
            });
            cx.notify();
        }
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let value = self.transparency();
        let step = if shift { 10 } else { 1 };
        match key {
            "enter" => self.submit_form(cx),
            "left" | "down" => self.set_transparency(value.saturating_sub(step), window, cx),
            "right" | "up" => self.set_transparency(value.saturating_add(step), window, cx),
            "home" => self.set_transparency(0, window, cx),
            "end" => self.set_transparency(100, window, cx),
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    pub(super) fn appearance_view(&self, cx: &Context<Self>) -> Div {
        let Some(a) = &self.appearance else {
            return div();
        };
        let group = || {
            col()
                .rounded(px(16.))
                .px(px(16.))
                .py(px(12.))
                .border_1()
                .border_color(rgba(0xffffffde))
                .bg(glass::tint(145., 0xffffffbe, 0xffffff64))
                .shadow(glass::soft_shadow())
        };
        let endpoint = |text: &'static str, value| {
            row()
                .id(text)
                .cursor_pointer()
                .text_size(px(12.))
                .h(px(24.))
                .text_color(rgb(if a.percent == value { BLUE } else { 0x526886 }))
                .hover(|d| d.text_color(rgb(BLUE)))
                .child(text)
                .on_click(cx.listener(move |this, _, w, cx| this.set_transparency(value, w, cx)))
        };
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
        col()
            .h(px(262.))
            .px(px(24.))
            .pt(px(5.))
            .gap(px(16.))
            .child(
                group()
                    .gap(px(5.))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(icon("material", 18., BLUE))
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("透明度"),
                            )
                            .child(
                                div()
                                    .font_family("Segoe UI")
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(BLUE))
                                    .child(format!("{}%", a.percent)),
                            ),
                    )
                    .child(
                        row().px(px(8.)).h(px(28.)).child(
                            Slider::new(&a.slider)
                                .horizontal()
                                .disabled(self.busy)
                                .bg(gradient(90., 0x56adff, BLUE))
                                .text_color(rgb(WHITE)),
                        ),
                    )
                    .child(
                        row()
                            .justify_between()
                            .child(endpoint("高斯模糊", 0))
                            .child(endpoint("通透玻璃", 100)),
                    ),
            )
            .child(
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
                    .on_click(cx.listener(|this, _, w, cx| {
                        if !this.busy {
                            this.set_transparency(50, w, cx);
                            if let Some(a) = &mut this.appearance {
                                a.sounds = true;
                            }
                            cx.notify();
                        }
                    })),
            )
            .into_any_element()
    }
}
