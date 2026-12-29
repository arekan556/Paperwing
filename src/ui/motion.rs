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

pub(super) fn foreground(window: &Window) -> bool {
    if !window.is_window_active() {
        return false;
    }
    // Windows may keep a minimized or tray-hidden HWND marked active.
    #[cfg(windows)]
    if crate::tray::parked(window) {
        return false;
    }
    true
}

#[derive(Clone, Copy, Default)]
pub(super) struct Tween {
    from: f32,
    to: f32,
    started: Option<Instant>,
    duration_ms: f32,
    // Initial speed as a multiple of the segment's average speed.
    speed: f32,
}

impl Tween {
    fn progress(self, now: Instant) -> f32 {
        self.started.map_or(1., |start| {
            (now.saturating_duration_since(start).as_secs_f32() * 1000. / self.duration_ms).min(1.)
        })
    }

    fn position(self, t: f32) -> f32 {
        if t == 0. {
            return self.from;
        }
        // The last frame reaches zero velocity and acceleration. This curve
        // is monotone for every initial speed in 0..=4, including reversals.
        let remaining = (1. - t).powi(3) * (1. + (3. - self.speed) * t);
        self.to + (self.from - self.to) * remaining
    }

    pub(super) fn sample(self, now: Instant) -> f32 {
        self.position(self.progress(now))
    }

    pub(super) fn move_to(&mut self, to: f32, ms: f32, now: Instant) {
        self.retarget(to, ms, 1.65, now);
    }

    fn retarget(&mut self, to: f32, mut ms: f32, mut speed: f32, now: Instant) {
        if self.to == to {
            return;
        }
        let t = self.progress(now);
        let from = self.position(t);
        if from == to {
            self.jump(to);
            return;
        }
        if t < 1. {
            let span = self.to - self.from;
            let distance = to - from;
            if distance * span > 0. {
                // Differentiate the old curve and preserve velocity across
                // same-direction wheel steps and consecutive tab changes.
                let slope = (1. - t).powi(2) * (self.speed + 4. * (3. - self.speed) * t);
                speed = (slope * span * ms / (self.duration_ms * distance)).min(4.);
            } else {
                // Turn immediately. A brief pointer crossing shouldn't
                // leave a full-duration trail under unrelated controls.
                ms *= (distance / span).abs().sqrt().clamp(0.25, 1.);
                speed = speed.min(0.65);
            }
        }
        *self = Self {
            from,
            to,
            started: Some(now),
            duration_ms: ms,
            speed,
        };
    }

    pub(super) fn jump(&mut self, value: f32) {
        self.to = value;
        self.from = value;
        self.started = None;
    }

    fn advance(&mut self, clock: &mut Clock) -> f32 {
        if self.started.is_none() {
            return self.to;
        }
        let value = self.sample(clock.now);
        if !clock.animate || value == self.to {
            self.jump(self.to);
            self.to
        } else {
            clock.again = true;
            value
        }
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
    rail_phase: f32,
    page: Tween,
    dialog: Tween,
    menu: Tween,
    settings: Tween,
    toast: Tween,
    last_page: Option<(Tab, bool, bool, bool)>,
    last_dialog: Option<Dialog>,
    landing: Option<Instant>,
    eye: [Tween; 2],
    aim: [f32; 2],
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
    pub(super) settings: f32,
    pub(super) arrow_offset: f32,
    pub(super) toast: f32,
    eye: (f32, f32),
    heat: [f32; HOT_COUNT],
}

impl Frame {
    pub(super) fn heat(&self, target: Hot) -> f32 {
        self.heat[target as usize]
    }

    pub(super) fn sheet_lift(&self) -> f32 {
        // Move through the resting point once, then settle within two pixels.
        // The scrim still uses the monotonic, reversible opacity channel.
        let remaining = 1. - self.dialog;
        remaining * (39. * remaining - 16.)
    }

    pub(super) fn viewpoint(&self) -> (f32, f32) {
        self.eye
    }
}

pub(super) fn row_entry(page: f32, index: usize) -> (f32, f32) {
    // Offscreen rows are never animated independently of the page transition.
    // A single finite timeline drives the whole visible range.
    let delay = index.min(5) as f32 * 0.078;
    let phase = ((page - 0.47) / 0.53 - delay) / (1. - delay);
    let remaining = 1. - phase.clamp(0., 1.);
    (13. * remaining, 1. - 0.46 * remaining)
}

impl Motion {
    pub(super) fn look(&mut self, x: f32, y: f32) {
        self.aim = [x.clamp(-1., 1.), y.clamp(-1., 1.)];
    }
}
fn settle(t: f32) -> f32 {
    // Lift, touch down, settle. This moves only the arrow, never its hitbox.
    -7. * (t * std::f32::consts::TAU).cos() * (1. - t).powi(2)
}

#[derive(Clone, Copy, Default)]
struct View {
    tab: Tab,
    searching: bool,
    empty: bool,
    compact: bool,
    section: usize,
    dialog: Option<Dialog>,
    notice: Option<u64>,
    sorting: bool,
}

impl Motion {
    fn begin_exit(&mut self, now: Instant) -> Duration {
        self.dialog.retarget(0., 128., 0.48, now);
        if self.dialog.started.is_none() {
            return Duration::ZERO;
        }
        self.closing = Some(now);
        // Fast reversals have a shorter return trip. Release the modal
        // hitbox at the end of that trip, including on a slow first frame.
        Duration::from_millis(self.dialog.duration_ms.ceil() as u64)
    }

    fn travel(&self, now: Instant) -> f32 {
        // Let the glass stretch near peak speed and recover before landing.
        1. - (1. - self.rail_phase) * (1. - self.rail.progress(now)).powi(2)
    }

    fn navigate(&mut self, view: View, now: Instant) {
        let page = (view.tab, view.searching, view.empty, view.compact);
        if self.last_page == Some(page) {
            return;
        }
        let previous = self.last_page.replace(page);
        let settled = self.page.progress(now) >= 1. && self.rail.progress(now) >= 1.;
        let rail = match view.tab {
            Tab::Category(c) => c as usize as f32,
            tab => Tab::PRIMARY.iter().position(|&t| t == tab).unwrap_or(0) as f32,
        };
        // Moving between groups changes the coordinate system. Never run a
        // primary-tab lens through unrelated labels in the category section.
        if previous
            .is_none_or(|p| matches!(p.0, Tab::Category(_)) != matches!(view.tab, Tab::Category(_)))
        {
            self.rail.jump(rail);
        } else if self.rail.to != rail {
            // Both halves of the lens's sine envelope have the same height.
            // Pick its ascending phase when changing direction mid-flight.
            let phase = self.travel(now);
            self.rail_phase = phase.min(1. - phase);
            let rows = (self.rail.sample(now) - rail).abs();
            self.rail.retarget(rail, 164. + 24. * rows, 0.94, now);
        }

        // The content swaps immediately. Never blank the first paint or
        // restart the entrance while the user is still scrubbing the rail.
        if let Some((tab, searching, empty, _)) = previous {
            if settled && view.dialog.is_none() {
                self.page.jump(if tab == view.tab { 0.76 } else { 0.47 });
                self.page.retarget(1., 224., 0.72, now);
            }
            let hero = |tab, searching: bool, empty| {
                empty && !searching && matches!(tab, Tab::Downloading | Tab::All)
            };
            if !hero(view.tab, view.searching, view.empty) {
                self.landing = None;
                if matches!(self.hover, Some(Hot::Hero | Hot::Link | Hot::Torrent)) {
                    self.hover = None;
                }
            } else if !hero(tab, searching, empty) {
                self.landing = Some(now);
            }
        } else {
            self.page.jump(1.);
        }
    }

    fn frame(&mut self, view: View, clock: &mut Clock) -> Frame {
        let now = clock.now;
        let dialog = view.dialog;
        self.navigate(view, now);
        if dialog == Some(Dialog::Form) && self.last_dialog == dialog {
            self.settings.retarget(view.section as f32, 212., 0.72, now);
        } else {
            // A prompt can temporarily cover a settings form on any page.
            // Its hidden indicator must never schedule another redraw.
            self.settings.jump(view.section as f32);
        }
        if dialog != self.last_dialog {
            self.last_dialog = dialog;
            self.hover = None;
        }
        if dialog.is_none() {
            self.dialog.jump(0.);
        } else if self.closing.is_none() {
            self.dialog.retarget(1., 229., 1.05, now);
        }
        if view.notice.is_some() {
            self.toast.move_to(1., 165., now);
        } else {
            self.toast.jump(0.);
        }
        if view.sorting {
            self.menu.move_to(1., 138., now);
        } else {
            self.menu.jump(0.);
        }
        let heat = std::array::from_fn(|i| {
            let hot = self.hover.is_some_and(|h| h as usize == i);
            self.heat[i].move_to(hot as u8 as f32, if hot { 136. } else { 168. }, now);
            self.heat[i].advance(clock)
        });
        let mut arrow_offset = 0.;
        if let Some(start) = self.landing {
            let t = now.saturating_duration_since(start).as_secs_f32() / 0.43;
            if clock.animate && t < 1. && dialog.is_none() {
                arrow_offset = settle(t);
                clock.again = true;
            } else {
                self.landing = None;
            }
        }
        let looking = view.empty && dialog.is_none() && clock.animate;
        for (axis, target) in self.eye.iter_mut().zip(self.aim) {
            if looking {
                let value = if matches!(self.hover, Some(Hot::Hero)) {
                    target
                } else {
                    0.
                };
                axis.retarget(value, 180., 1.8, now);
            } else {
                axis.jump(0.);
            }
        }
        Frame {
            heat,
            eye: (self.eye[0].advance(clock), self.eye[1].advance(clock)),
            rail: self.rail.advance(clock),
            travel: self.travel(now),
            page: self.page.advance(clock),
            dialog: self.dialog.advance(clock),
            menu: self.menu.advance(clock),
            settings: self.settings.advance(clock),
            toast: self.toast.advance(clock),
            arrow_offset,
        }
    }
}

impl Desktop {
    pub(super) fn motion_enabled(&self, window: &Window) -> bool {
        self.motion.allowed && self.effects().motion && foreground(window)
    }

    pub(super) fn motion_frame(&mut self, window: &Window, empty: bool) -> Frame {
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
        let view = View {
            tab: self.list.tab,
            searching: self.list.has_query(),
            empty,
            compact: self.compact,
            section,
            dialog,
            notice: self.toast.as_ref().map(|_| self.toast_id),
            sorting: self.sorting,
        };
        let frame = self.motion.frame(view, &mut clock);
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
        let delay = self.motion.begin_exit(token);
        if delay.is_zero() {
            self.dismiss_now(window, cx);
            return;
        }
        self.focus.focus(window);
        cx.spawn_in(window, async move |this, cx| {
            gpui::Timer::after(delay.saturating_sub(token.elapsed())).await;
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
    use super::{Clock, Dialog, Duration, Frame, Hot, Instant, Motion, Tab, Tween, View, settle};

    fn render(motion: &mut Motion, view: View, now: Instant) -> (Frame, bool) {
        let mut clock = Clock {
            now,
            animate: true,
            again: false,
        };
        let frame = motion.frame(view, &mut clock);
        (frame, clock.again)
    }

    #[test]
    fn entry_has_a_brief_finite_cascade_and_never_moves_rows_at_rest() {
        let (a, alpha) = super::row_entry(0.61, 0);
        let (b, beta) = super::row_entry(0.61, 2);
        assert!(a > 0. && a < b && alpha > beta && beta >= 0.52);
        for i in [0, 1, 2, 8, 99, usize::MAX] {
            assert_eq!(super::row_entry(1., i), (0., 1.));
            assert!(super::row_entry(0.47, i).0 <= 14.);
        }
        assert_eq!(super::row_entry(0.77, 7), super::row_entry(0.77, 98));
    }

    #[test]
    fn sheet_lift_brakes_and_returns_gently_to_center() {
        let mut m = Motion::default();
        let t = Instant::now();
        let view = View {
            dialog: Some(Dialog::Details),
            ..View::default()
        };
        let frames = (0..=60)
            .map(|i| {
                render(&mut m, view, t + Duration::from_millis(i * 5))
                    .0
                    .sheet_lift()
            })
            .collect::<Vec<_>>();
        assert!(frames[0] > 16. && frames[0] <= 28.);
        assert!(frames.iter().any(|v| *v < -0.35));
        assert!(frames.iter().all(|v| *v >= -2.));
        assert_eq!(frames[60], 0.);
    }

    #[test]
    fn empty_view_follows_the_pointer_only_while_it_is_hovered() {
        let mut m = Motion::default();
        let mut v = View {
            empty: true,
            ..View::default()
        };
        let t = Instant::now();
        render(&mut m, v, t);
        m.hover = Some(Hot::Hero);
        m.look(2., -1.);
        assert!(render(&mut m, v, t).1);
        let (f, again) = render(&mut m, v, t + Duration::from_millis(320));
        assert_eq!(f.viewpoint(), (1., -1.));
        assert!(!again);
        v.dialog = Some(Dialog::Form);
        let (f, _) = render(&mut m, v, t + Duration::from_millis(350));
        assert_eq!(f.viewpoint(), (0., 0.));
        assert!(!render(&mut m, v, t + Duration::from_millis(660)).1);
    }

    #[test]
    fn dismissing_a_partial_sheet_releases_input_as_soon_as_it_is_gone() {
        let mut motion = Motion::default();
        let start = Instant::now();
        let view = View {
            dialog: Some(Dialog::Details),
            ..View::default()
        };
        render(&mut motion, view, start);
        let exit = start + Duration::from_millis(20);
        let (visible, _) = render(&mut motion, view, exit);
        let delay = motion.begin_exit(exit);
        assert_eq!(render(&mut motion, view, exit).0.dialog, visible.dialog);
        assert!(render(&mut motion, view, exit + delay / 2).0.dialog > 0.);
        let (gone, again) = render(&mut motion, view, exit + delay);
        assert!(gone.dialog < 0.001);
        assert!(!again);
    }

    #[test]
    fn cancelling_before_the_sheet_is_painted_requires_no_timer() {
        let mut motion = Motion::default();
        let start = Instant::now();
        let view = View {
            dialog: Some(Dialog::Form),
            ..View::default()
        };
        render(&mut motion, view, start);
        assert_eq!(motion.begin_exit(start), Duration::ZERO);
    }

    #[test]
    fn all_motion_settles_while_inactive_and_stays_quiet_on_return() {
        let mut motion = Motion::default();
        let start = Instant::now();
        let mut view = View {
            tab: Tab::Finished,
            ..View::default()
        };
        render(&mut motion, view, start);
        view.tab = Tab::Downloading;
        view.empty = true;
        let (active, again) = render(&mut motion, view, start);
        assert!(again && active.arrow_offset != 0.);
        let mut clock = Clock {
            now: start + Duration::from_millis(10),
            animate: false,
            again: false,
        };
        let parked = motion.frame(view, &mut clock);
        assert_eq!(parked.page, 1.);
        assert_eq!(parked.rail, 1.);
        assert_eq!(parked.arrow_offset, 0.);
        assert!(!clock.again);
        assert!(!render(&mut motion, view, clock.now).1);
    }

    #[test]
    fn first_paint_shows_the_selected_list_without_a_placeholder_transition() {
        let view = View {
            tab: Tab::Finished,
            ..View::default()
        };
        let (frame, again) = render(&mut Motion::default(), view, Instant::now());
        assert_eq!(frame.rail, 2.);
        assert_eq!(frame.page, 1.);
        assert!(!again);
    }

    #[test]
    fn reversing_tabs_keeps_content_visible_and_preserves_the_lens_shape() {
        let start = Instant::now();
        let mut motion = Motion::default();
        let mut view = View::default();
        render(&mut motion, view, start);
        let tap = start + Duration::from_secs(1);
        view.tab = Tab::Trash;
        render(&mut motion, view, tap);
        let turn = tap + Duration::from_millis(65);
        let (before, _) = render(&mut motion, view, turn);
        assert!(before.rail > 0. && before.rail < 3.);
        view.tab = Tab::All;
        let (after, _) = render(&mut motion, view, turn);
        assert_eq!(before.rail, after.rail);
        assert!(after.page >= before.page);
        let stretch = |phase: f32| (std::f32::consts::PI * phase).sin();
        assert!((stretch(before.travel) - stretch(after.travel)).abs() < 0.001);
        let (settled, again) = render(&mut motion, view, turn + Duration::from_millis(300));
        assert_eq!(settled.rail, 0.);
        assert_eq!(settled.page, 1.);
        assert!(!again);
    }

    #[test]
    fn a_run_of_shortcuts_does_not_keep_dimming_the_list() {
        let start = Instant::now();
        let mut motion = Motion::default();
        let mut view = View::default();
        render(&mut motion, view, start);
        let mut previous = 0.;
        for (i, tab) in [Tab::Downloading, Tab::Finished, Tab::Trash]
            .into_iter()
            .enumerate()
        {
            view.tab = tab;
            let (frame, _) = render(
                &mut motion,
                view,
                start + Duration::from_millis(100 * i as u64),
            );
            assert!(frame.page >= previous);
            previous = frame.page;
        }
    }

    #[test]
    fn a_sidebar_click_does_not_clear_hover_under_a_stationary_pointer() {
        let start = Instant::now();
        let mut motion = Motion::default();
        let mut view = View::default();
        render(&mut motion, view, start);
        motion.hover = Some(Hot::Downloads);
        render(&mut motion, view, start);
        view.tab = Tab::Downloading;
        let (frame, _) = render(&mut motion, view, start + Duration::from_millis(400));
        assert_eq!(frame.heat(Hot::Downloads), 1.);
        let (frame, again) = render(&mut motion, view, start + Duration::from_secs(1));
        assert_eq!(frame.heat(Hot::Downloads), 1.);
        assert!(!again);
    }

    #[test]
    fn a_sheet_replacing_a_form_keeps_the_scrim_and_rests_with_hidden_settings() {
        let start = Instant::now();
        let mut motion = Motion::default();
        let mut view = View {
            dialog: Some(Dialog::Form),
            section: 5,
            ..View::default()
        };
        render(&mut motion, view, start);
        let ready = start + Duration::from_secs(1);
        let (form, _) = render(&mut motion, view, ready);
        assert_eq!(form.dialog, 1.);
        view.dialog = Some(Dialog::Close);
        let (prompt, _) = render(&mut motion, view, ready);
        assert_eq!(prompt.dialog, form.dialog);
        assert!(!render(&mut motion, view, ready + Duration::from_secs(1)).1);
        view.dialog = Some(Dialog::Form);
        let (resumed, again) = render(&mut motion, view, ready + Duration::from_secs(2));
        assert_eq!(resumed.settings, 5.);
        assert!(!again);
    }

    #[test]
    fn switching_between_empty_task_views_does_not_restart_the_same_illustration() {
        let start = Instant::now();
        let mut motion = Motion::default();
        let mut view = View {
            empty: true,
            ..View::default()
        };
        render(&mut motion, view, start);
        view.tab = Tab::Downloading;
        let (frame, _) = render(&mut motion, view, start + Duration::from_secs(1));
        assert_eq!(frame.arrow_offset, 0.);
    }

    #[test]
    fn replacing_a_toast_keeps_it_visible() {
        let start = Instant::now();
        let mut motion = Motion::default();
        let mut view = View {
            notice: Some(1),
            ..View::default()
        };
        render(&mut motion, view, start);
        view.notice = Some(2);
        let (frame, again) = render(&mut motion, view, start + Duration::from_secs(1));
        assert_eq!(frame.toast, 1.);
        assert!(!again);
    }

    #[test]
    fn reversing_before_the_first_frame_needs_no_idle_redraws() {
        let now = Instant::now();
        let mut hover = Tween::default();
        hover.move_to(1., 170., now);
        hover.move_to(0., 170., now);
        let mut clock = Clock {
            now,
            animate: true,
            again: false,
        };
        assert_eq!(hover.advance(&mut clock), 0.);
        assert!(!clock.again);
    }

    #[test]
    fn continuing_in_the_same_direction_carries_speed_across_the_new_target() {
        let start = Instant::now();
        let next = start + Duration::from_millis(56);
        let delta = Duration::from_millis(1);
        let mut tween = Tween::default();
        tween.move_to(1., 180., start);
        let position = tween.sample(next);
        let incoming = position - tween.sample(next - delta);
        tween.move_to(2., 180., next);
        let outgoing = tween.sample(next + delta) - position;
        assert!(incoming > 0.);
        assert!((outgoing - incoming).abs() < incoming * 0.1);
    }

    #[test]
    fn brief_pointer_crossing_fades_back_quickly_without_overshooting() {
        let start = Instant::now();
        let mut hover = Tween::default();
        hover.move_to(1., 170., start);
        let turn = start + Duration::from_millis(12);
        let mut previous = hover.sample(turn);
        assert!(previous > 0.);
        hover.move_to(0., 185., turn);
        for step in 1..=20 {
            let value = hover.sample(turn + Duration::from_millis(step * 5));
            assert!((0. ..=previous).contains(&value));
            previous = value;
        }
        assert_eq!(previous, 0.);
    }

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
