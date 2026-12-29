//! Pointer-driven paper effects. Layout markers don't participate in hit
//! testing. Samples and frame requests all use the main window's clock.
mod bird;
mod breeze;
mod flight;
mod flower;
mod garden;
mod sprite;

use super::*;
use flight::{Flight, Pose};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

type XY = [f32; 2];
type Rect = Bounds<Pixels>;

fn xy(p: Point<Pixels>) -> XY {
    [p.x.into(), p.y.into()]
}
fn viewport(w: &Window) -> XY {
    let v = w.viewport_size();
    [v.width.into(), v.height.into()]
}

#[derive(Clone, Copy)]
pub(super) enum Region {
    Nav,
    Categories,
    Vine,
    Sprig,
    Hero,
    Surface,
    Words,
}

#[derive(Default)]
pub(super) struct Scene {
    bounds: Rc<[Cell<Rect>; 7]>,
    previous: Option<(XY, Instant)>,
    last_frame: Option<Instant>,
    menu: [f32; 10],
    garden: garden::Garden,
    breeze: Rc<RefCell<breeze::Breeze>>,
    flight: Option<Flight>,
    delivery: Option<(Tab, Instant)>,
    pose: Option<Pose>,
    bird: Rc<RefCell<sprite::Sprite>>,
    size: XY,
    bounce: Option<(Tab, Instant)>,
    bump: f32,
    empty: bool,
}

fn proximity(pos: XY, center: XY, width: f32) -> f32 {
    let dx = (pos[0] - center[0]) / (width * 0.72 + 52.);
    let dy = (pos[1] - center[1]) / (glass::ROW_HEIGHT * 1.32);
    let u = (1. - dx.hypot(dy)).max(0.);
    u * u * (3. - 2. * u)
}

impl Scene {
    pub(super) fn marker(&self, region: Region) -> impl IntoElement + use<> {
        let areas = self.bounds.clone();
        canvas(
            move |bounds, _, _| areas[region as usize].set(bounds),
            |_, (), _, _| {},
        )
        .absolute()
        .inset_0()
    }
    fn area(&self, which: Region) -> Rect {
        self.bounds[which as usize].get()
    }
    fn nav_at(&self, index: usize) -> XY {
        let b = self.area(Region::Nav);
        [
            b.center().x.into(),
            f32::from(b.top())
                + glass::ROW_HEIGHT * 0.5
                + index as f32 * (glass::ROW_HEIGHT + glass::GAP),
        ]
    }
    pub(super) fn near(&self, i: usize) -> f32 {
        self.menu.get(i).copied().unwrap_or(0.)
    }
    pub(super) fn clear_area(&self, which: Region) {
        self.bounds[which as usize].set(Rect::default());
    }
    fn targets(&self) -> [f32; 10] {
        let width = f32::from(self.area(Region::Nav).size.width);
        if let Some((p, _)) = self.previous
            && width > 0.
        {
            let categories = self.area(Region::Categories);
            let height = f32::from(categories.size.height) / 6.;
            std::array::from_fn(|i| {
                if i < 4 {
                    return proximity(p, self.nav_at(i), width);
                }
                if height < 1. {
                    return 0.;
                }
                let x = f32::from(categories.center().x);
                let y = f32::from(categories.top()) + (i as f32 - 3.5) * height;
                proximity(
                    [p[0], (p[1] - y) * glass::ROW_HEIGHT / height],
                    [x, 0.],
                    width,
                )
            })
        } else {
            [0.; 10]
        }
    }
    fn hold(&self) -> bool {
        self.flight.as_ref().is_some_and(Flight::held)
    }
    pub(super) fn recall(&mut self) -> bool {
        if let Some(flight) = &mut self.flight {
            flight.recall(Instant::now());
            true
        } else {
            false
        }
    }
    pub(super) fn suspend(&mut self) {
        self.previous = None;
        self.last_frame = None;
        self.menu = [0.; 10];
        self.change_page();
    }
    pub(super) fn change_page(&mut self) {
        self.flight = None;
        self.delivery = None;
        self.pose = None;
        self.bounce = None;
        self.bump = 0.;
        self.garden.reset();
        self.breeze.borrow_mut().clear();
    }
    pub(super) fn letter(&self) -> f32 {
        if self.flight.is_some() {
            self.pose.as_ref().map_or(1., |p| p.letter)
        } else {
            1.
        }
    }
    pub(super) fn airborne(&self) -> bool {
        self.flight.is_some()
    }
    pub(super) fn bump(&self) -> f32 {
        self.bump
    }
    fn animate_bird(&mut self, now: Instant, dt: f32, flowers: bool) -> bool {
        let pose = if let Some(f) = self.flight.as_mut() {
            f.sample(now)
        } else if let Some((target, start)) = self.delivery {
            let index = if target == Tab::Finished { 2 } else { 1 };
            let y = self.nav_at(index)[1];
            let end = [f32::from(self.area(Region::Nav).left()) + 24.5, y];
            flight::delivery(
                [self.size[0] * 0.62, self.size[1] * 0.48],
                end,
                now.saturating_duration_since(start).as_secs_f32(),
            )
        } else {
            None
        };
        if let (Some(last), Some(next)) = (&self.pose, &pose)
            && flowers
            && last.center != next.center
        {
            self.brush(last.center, next.center, dt, now, true);
        }
        if pose.is_none() {
            self.flight = None;
            self.delivery = None;
        }
        self.pose = pose;
        self.pose.as_ref().is_some_and(|p| p.animate)
    }
}

impl Desktop {
    pub(super) fn deliver(&mut self, target: Tab, w: &Window) {
        if self.motion_enabled(w) && !self.modal() && !self.sorting {
            self.paper.flight = None;
            self.paper.pose = None;
            self.paper.delivery = Some((target, Instant::now()));
            self.clock.after_input(w);
        }
    }

    pub(super) fn paper_frame(&mut self, w: &Window, empty: bool) {
        let now = Instant::now();
        let enabled = self.effects();
        let active = motion::foreground(w) && !self.modal() && !self.sorting;
        let animate = active && self.motion_enabled(w);
        let s = &mut self.paper;
        let size = viewport(w);
        if !active || s.size != size {
            s.suspend();
            s.size = size;
        }
        if s.empty != empty {
            s.garden.reset();
            s.empty = empty;
        }
        if !empty || self.list.tab != Tab::All || self.list.has_query() {
            s.flight = None;
        }
        let dt = s.last_frame.replace(now).map_or(1. / 60., |last| {
            (now - last).as_secs_f32().clamp(0.001, 0.06)
        });
        let mut again = false;
        let target = if enabled.flair && active {
            s.targets()
        } else {
            [0.; 10]
        };
        // Time spent idle predates the new pointer position. Do not consume
        // most of the hover transition on the first frame after a pause.
        let hover_dt = if dt > 0.04 { 1. / 60. } else { dt };
        let easing = 1. - (-hover_dt * 21.).exp();
        for (level, to) in s.menu.iter_mut().zip(target) {
            let diff = to - *level;
            if !animate || diff.abs() < 0.002 {
                *level = to;
            } else {
                *level += diff * easing;
                again = true;
            }
        }
        if !animate {
            s.flight = None;
            s.delivery = None;
            s.pose = None;
            s.bounce = None;
            s.bump = 0.;
            s.breeze.borrow_mut().clear();
        } else {
            again |= s.animate_bird(now, dt, enabled.flowers);
            again |= s.breeze.borrow_mut().advance(dt);
            again |= s.garden.advance(dt, now);
            if let Some((tab, begin)) = s.bounce {
                let phase = (now - begin).as_secs_f32() / 0.84;
                if tab == self.list.tab && phase < 1. && empty {
                    s.bump = (phase * std::f32::consts::TAU).sin() * (1. - phase).powi(2) * 1.8;
                    again = true;
                } else {
                    s.bounce = None;
                    s.bump = 0.;
                }
            }
        }
        if again {
            self.clock.request(w);
        }
    }

    pub(super) fn play_hero(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.modal() || self.sorting {
            return;
        }
        cx.stop_propagation();
        if self.list.has_query() {
            self.clear_search(w, cx);
            return;
        }
        if !self.motion_enabled(w) {
            return;
        }
        let now = Instant::now();
        let s = &mut self.paper;
        let b = s.area(Region::Hero);
        let home = xy(b.center());
        match self.list.tab {
            Tab::All => {
                if !s.recall() {
                    s.pose = None;
                    s.delivery = None;
                    s.flight = Some(Flight::new(
                        home,
                        b.size.width.into(),
                        viewport(w),
                        s.area(Region::Surface).top().into(),
                        xy(e.position),
                        now,
                    ));
                }
            }
            tab => {
                s.bounce = Some((tab, now));
                let mut air = s.breeze.borrow_mut();
                air.ripple(home, 0.8);
                if tab == Tab::Finished {
                    air.burst(home, 1, 7);
                }
            }
        }
        self.clock.after_input(w);
    }

    fn paper_move(&mut self, event: &MouseMoveEvent, w: &Window) {
        if self.modal() || self.sorting || !w.is_window_active() {
            return;
        }
        let p = xy(event.position);
        let now = Instant::now();
        let effects = self.effects();
        let motion = self.motion_enabled(w);
        let s = &mut self.paper;
        let mut redraw = false;
        if let Some(f) = &mut s.flight
            && f.held()
        {
            if event.dragging() {
                f.trace(p);
            } else {
                f.release(now);
            }
            redraw = true;
        }
        let last = s.previous;
        if last.is_none_or(|(old, _)| old != p) {
            s.previous = Some((p, now));
            redraw |= effects.flair && s.targets() != s.menu;
            if effects.flowers
                && motion
                && let Some((old, t)) = last
            {
                redraw |= s.brush(old, p, (now - t).as_secs_f32(), now, false);
            }
        }
        if redraw {
            self.clock.after_input(w);
        }
    }

    /// Paint the bird above the page, but below native dialogs. The observer
    /// never takes a hitbox away from buttons, the search field or the list.
    pub(super) fn paper_overlay(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let view = cx.weak_entity();
        let s = &self.paper;
        let pose = s.pose.clone();
        let bird = s.bird.clone();
        let breeze = s.breeze.clone();
        let pocket = s.flight.as_ref().map(|_| s.area(Region::Hero));
        canvas(
            |_, _, _| (),
            move |_, (), w, _| {
                let moved = view.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, w, cx| {
                    if phase.capture() {
                        let _ = moved.update(cx, |this, _| this.paper_move(e, w));
                    }
                });
                let left = view.clone();
                w.on_mouse_event(move |_: &MouseExitEvent, phase, w, cx| {
                    if phase.capture() {
                        let _ = left.update(cx, |this, _| {
                            if this.paper.previous.take().is_some() {
                                this.clock.after_input(w);
                            }
                        });
                    }
                });
                w.on_mouse_event(move |e: &MouseUpEvent, phase, w, cx| {
                    if phase.capture() && e.button == MouseButton::Left {
                        let _ = view.update(cx, |this, cx| {
                            if this.paper.hold()
                                && let Some(f) = &mut this.paper.flight
                            {
                                f.trace(xy(e.position));
                                f.release(Instant::now());
                                this.clock.after_input(w);
                                cx.stop_propagation();
                            }
                        });
                    }
                });
                breeze.borrow().paint(w);
                if let Some(p) = &pose {
                    breeze::guide(w, &p.guide);
                    breeze::trail(w, &p.trail, p.opacity);
                }
                bird.borrow_mut().paint(w, pose.as_ref(), pocket);
            },
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
mod tests {
    use super::proximity;
    #[test]
    fn proximity_tracks_the_closest_row_before_hover() {
        let c = [96., 211.];
        let at = |x, y| proximity([x, y], c, 164.);
        assert_eq!(at(500., 211.), 0.);
        assert!(at(206., 211.) > 0.2 && at(206., 211.) > at(206., 164.));
        assert!(at(93., 211.) > at(206., 211.));
    }
}
