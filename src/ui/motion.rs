//! Short, reversible transitions owned by the window. The clock is shared by
//! all elements in a frame. No interval or idle animation loop is needed.
use super::{Context, Desktop, Tab, Window};
use std::time::{Duration, Instant};

#[cfg(windows)]
pub(super) fn system_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled = 1_i32;
    // SPI_GETCLIENTAREAANIMATION writes one Win32 BOOL into the caller's buffer.
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0);
    }
    enabled != 0
}

#[cfg(not(windows))]
pub(super) fn system_motion() -> bool {
    true
}

#[derive(Clone, Copy, Default)]
pub(super) struct Tween {
    from: f32,
    to: f32,
    started: Option<Instant>,
    duration_ms: f32,
}

impl Tween {
    fn progress(self, now: Instant) -> f32 {
        self.started.map_or(1., |start| {
            (now.saturating_duration_since(start).as_secs_f32() * 1000. / self.duration_ms).min(1.)
        })
    }

    pub(super) fn sample(self, now: Instant) -> f32 {
        // A small ease-out tail makes rapid direction changes responsive.
        self.to + (self.from - self.to) * (1. - self.progress(now)).powi(3)
    }

    pub(super) fn move_to(&mut self, to: f32, ms: f32, now: Instant) {
        if self.to != to {
            self.from = self.sample(now);
            self.to = to;
            self.started = Some(now);
            self.duration_ms = ms;
        }
    }

    pub(super) fn jump(&mut self, value: f32) {
        self.to = value;
        self.from = value;
        self.started = None;
    }

    fn advance(&mut self, clock: &mut Clock) -> f32 {
        if !clock.animate || self.progress(clock.now) >= 1. {
            self.jump(self.to);
        } else {
            clock.again = true;
        }
        self.sample(clock.now)
    }
}

struct Clock {
    now: Instant,
    animate: bool,
    again: bool,
}

const HOT_COUNT: usize = 9;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(super) enum Hot {
    Create,
    Preferences,
    Link,
    Torrent,
    Hero,
    Downloads,
    Complete,
    All,
    Trash,
}

#[derive(Default)]
pub(super) struct Motion {
    pub(super) allowed: bool,
    pub(super) closing: Option<Instant>,
    pub(super) hover: Option<Hot>,
    heat: [Tween; HOT_COUNT],
    rail: Tween,
    page: Tween,
    dialog: Tween,
    menu: Tween,
    focus: Tween,
    settings: Tween,
    toast: Tween,
    last_notice: Option<u64>,
    last_page: Option<(Tab, bool, bool, bool)>,
    last_dialog: Option<Dialog>,
    landing: Option<Instant>,
}

impl Motion {
    pub(super) fn new() -> Self {
        Self {
            allowed: system_motion(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Close,
    Inspect,
    Verify,
    Form,
    Details,
    Confirm,
    Source,
}

pub(super) struct Frame {
    pub(super) rail: f32,
    pub(super) travel: f32,
    pub(super) page: f32,
    pub(super) dialog: f32,
    pub(super) menu: f32,
    pub(super) focus: f32,
    pub(super) settings: f32,
    pub(super) arrow_offset: f32,
    pub(super) toast: f32,
    heat: [f32; HOT_COUNT],
}

impl Frame {
    pub(super) fn heat(&self, target: Hot) -> f32 {
        self.heat[target as usize]
    }
}

fn settle(t: f32) -> f32 {
    // Lift, touch down, settle. This moves only the arrow, never its hitbox.
    -7. * (t * std::f32::consts::TAU).cos() * (1. - t).powi(2)
}

impl Desktop {
    pub(super) fn motion_enabled(&self, window: &Window) -> bool {
        self.motion.allowed && window.is_window_active()
    }

    pub(super) fn motion_frame(&mut self, window: &Window, empty: bool, focused: bool) -> Frame {
        let now = Instant::now();
        let mut clock = Clock {
            now,
            animate: self.motion_enabled(window),
            again: false,
        };
        let section = self
            .options
            .as_ref()
            .map_or(0, |editor| editor.page_index());
        let dialog = if self.close_prompt.is_some() {
            Some(Dialog::Close)
        } else if self.inspect.is_some() {
            Some(Dialog::Inspect)
        } else if self.verifier.is_some() {
            Some(Dialog::Verify)
        } else if self.source_edit.is_some() {
            Some(Dialog::Source)
        } else if self.form.is_some() {
            Some(Dialog::Form)
        } else if self.details.is_some() {
            Some(Dialog::Details)
        } else {
            self.confirm.as_ref().map(|_| Dialog::Confirm)
        };
        let motion = &mut self.motion;
        let searching = !self.list.query.trim().is_empty();
        let page = (self.list.tab, searching, empty, self.compact);
        let rail = Tab::PRIMARY
            .iter()
            .position(|&tab| tab == self.list.tab)
            .map_or(motion.rail.to, |index| index as f32);
        if motion
            .last_page
            .is_some_and(|p| matches!(p.0, Tab::Category(_)))
        {
            motion.rail.jump(rail);
        }
        motion.rail.move_to(rail, 252., now);
        if motion.last_page != Some(page) {
            motion.last_page = Some(page);
            motion.page.jump(0.);
            motion.page.move_to(1., 218., now);
            motion.landing =
                (empty && !searching && matches!(self.list.tab, Tab::Downloading | Tab::All))
                    .then_some(now);
            motion.hover = None;
        }
        if dialog != motion.last_dialog {
            motion.dialog.jump(0.);
            motion.last_dialog = dialog;
            motion.hover = None;
        }
        if let Some(start) = motion.closing {
            motion.dialog.move_to(0., 128., start);
        } else if dialog.is_some() {
            motion.dialog.move_to(1., 206., now);
        }
        let notice = self.toast.as_ref().map(|_| self.toast_id);
        if motion.last_notice != notice {
            motion.last_notice = notice;
            motion.toast.jump(0.);
        }
        if notice.is_some() {
            motion.toast.move_to(1., 185., now);
        }
        motion.focus.move_to(focused as u8 as f32, 150., now);
        if dialog != Some(Dialog::Form) {
            motion.settings.jump(0.);
        }
        motion.settings.move_to(section as f32, 224., now);
        motion.menu.move_to(self.sorting as u8 as f32, 155., now);
        if !self.sorting {
            motion.menu.jump(0.);
        }
        let heat = std::array::from_fn(|i| {
            let hot = motion.hover.is_some_and(|h| h as usize == i);
            motion.heat[i].move_to(hot as u8 as f32, if hot { 172. } else { 224. }, now);
            motion.heat[i].advance(&mut clock)
        });
        let mut arrow_offset = 0.;
        if let Some(start) = motion.landing {
            let t = now.saturating_duration_since(start).as_secs_f32() / 0.58;
            if clock.animate && t < 1. && dialog.is_none() {
                arrow_offset = settle(t);
                clock.again = true;
            } else {
                motion.landing = None;
            }
        }
        let frame = Frame {
            heat,
            rail: motion.rail.advance(&mut clock),
            travel: motion.rail.progress(now),
            page: motion.page.advance(&mut clock),
            dialog: motion.dialog.advance(&mut clock),
            menu: motion.menu.advance(&mut clock),
            focus: motion.focus.advance(&mut clock),
            settings: motion.settings.advance(&mut clock),
            toast: motion.toast.advance(&mut clock),
            arrow_offset,
        };
        if clock.again {
            self.clock.request(window);
        }
        frame
    }

    // Only direct cancel gestures wait for the exit animation.
    pub(super) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.modal()
            || !self.motion_enabled(window)
            || self.motion.closing.is_some()
            || self.busy
        {
            self.dismiss_now(window, cx);
            return;
        }
        let token = Instant::now();
        self.motion.closing = Some(token);
        self.focus.focus(window);
        cx.spawn_in(window, async move |this, cx| {
            gpui::Timer::after(Duration::from_millis(128)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.motion.closing == Some(token) {
                    this.dismiss_now(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Clock, Duration, Instant, Tween, settle};

    #[test]
    fn retargeting_starts_at_the_painted_position_and_comes_to_rest() {
        let start = Instant::now();
        let next = start + Duration::from_millis(62);
        let mut tween = Tween::default();
        tween.move_to(3., 224., start);
        let part = tween.sample(next);
        assert!(part > 0. && part < 3.);
        tween.move_to(0., 224., next);
        assert!((tween.sample(next) - part).abs() < 0.0001);
        let mut clock = Clock {
            now: next,
            animate: true,
            again: false,
        };
        tween.advance(&mut clock);
        assert!(clock.again);
        clock.now += Duration::from_millis(225);
        clock.again = false;
        assert_eq!(tween.advance(&mut clock), 0.);
        assert!(!clock.again);
    }

    #[test]
    fn disabling_motion_does_not_replay_a_stale_frame_on_activation() {
        let now = Instant::now();
        let mut tween = Tween::default();
        tween.move_to(1., 200., now);
        let mut clock = Clock {
            now,
            animate: false,
            again: false,
        };
        assert_eq!(tween.advance(&mut clock), 1.);
        clock.animate = true;
        assert_eq!(tween.advance(&mut clock), 1.);
        assert!(!clock.again);
    }

    #[test]
    fn landing_has_a_small_rebound_and_stops_exactly_at_rest() {
        assert!(settle(0.) < 0.);
        assert!((0. ..=3.).contains(&settle(0.5)));
        assert_eq!(settle(1.), 0.);
    }
}
