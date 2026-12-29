//! One scheduled refresh per window, independent of the number of visible rows.
use gpui::{EntityId, Window};
use std::{cell::Cell, rc::Rc};

#[derive(Clone)]
pub(super) struct FrameClock(Rc<Scheduler>);

struct Scheduler {
    view: EntityId,
    requested: Cell<bool>,
    #[cfg(windows)]
    output: super::display_clock::DisplayClock,
    #[cfg(windows)]
    last_tick: Cell<Option<u64>>,
    #[cfg(feature = "frame-trace")]
    samples: std::cell::RefCell<Option<Trace>>,
}

impl FrameClock {
    pub(super) fn new(view: EntityId, _window: &Window) -> Self {
        Self(Rc::new(Scheduler {
            view,
            requested: Cell::new(false),
            #[cfg(windows)]
            output: super::display_clock::DisplayClock::new(_window),
            #[cfg(windows)]
            last_tick: Cell::new(None),
            #[cfg(feature = "frame-trace")]
            samples: std::cell::RefCell::new(Trace::new()),
        }))
    }

    pub(super) fn request(&self, window: &Window) {
        #[cfg(feature = "frame-trace")]
        if let Some(sample) = self
            .0
            .samples
            .borrow_mut()
            .as_mut()
            .and_then(|t| t.frames.last_mut())
        {
            sample.2 = true;
        }
        self.after_input(window);
    }

    /// An input arriving after an idle interval starts a new sequence. Don't
    /// retrospectively count the preceding idle time as a missed frame.
    pub(super) fn after_input(&self, window: &Window) {
        if self.0.requested.replace(true) {
            return;
        }
        #[cfg(windows)]
        self.0.output.arm();
        Self::next(window, self.0.clone());
    }

    fn next(window: &Window, state: Rc<Scheduler>) {
        window.on_next_frame(move |_window, cx| {
            // Both GPUI's DWM pump and the monitor can invalidate a window.
            // Consume a monitor pulse at most once. A disconnected display
            // or virtual desktop without vblank falls back to GPUI.
            #[cfg(windows)]
            if let Some(tick) = state.output.tick()
                && state.last_tick.replace(Some(tick)) == Some(tick)
                && _window.is_window_active()
            {
                Self::next(_window, state);
                return;
            }
            state.requested.set(false);
            cx.notify(state.view);
        });
    }

    #[cfg(feature = "frame-trace")]
    pub(super) fn record(&self, window: &Window, stage: &'static str) {
        if let Some(trace) = self.0.samples.borrow_mut().as_mut() {
            trace.frames.push((
                trace.start.elapsed().as_micros(),
                window.is_window_active(),
                false,
                stage,
                #[cfg(windows)]
                self.0.output.refresh_hz(),
                #[cfg(not(windows))]
                0,
            ));
        }
    }
}

// No frame logging or file access in regular binaries. In a diagnostic build
// retain only timing data, and write once after the measurement.
#[cfg(feature = "frame-trace")]
struct Trace {
    start: std::time::Instant,
    path: std::path::PathBuf,
    frames: Vec<(u128, bool, bool, &'static str, u32)>,
}

#[cfg(feature = "frame-trace")]
impl Trace {
    fn new() -> Option<Self> {
        Some(Self {
            start: std::time::Instant::now(),
            path: std::env::var_os("FRAME_TRACE")?.into(),
            frames: Vec::with_capacity(4096),
        })
    }
}

#[cfg(feature = "frame-trace")]
impl Drop for Trace {
    fn drop(&mut self) {
        use std::io::{BufWriter, Write};
        if let Ok(file) = std::fs::File::create_new(&self.path) {
            let mut writer = BufWriter::new(file);
            let _ = writeln!(writer, "time_us,active,animating,stage,refresh_hz");
            for &(t, active, animating, stage, hz) in &self.frames {
                let _ = writeln!(
                    writer,
                    "{t},{},{},{stage},{hz}",
                    active as u8, animating as u8
                );
            }
        }
    }
}
