//! The DWM clock is process-wide. An animation on a second display needs the
//! vertical blanks of that output instead. Keep all DXGI work off the UI thread.
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc::{Receiver, SyncSender, TryRecvError, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HWND,
        Graphics::{
            Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput},
            Gdi::{
                DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, HMONITOR,
                InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
            },
        },
        UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsIconic, IsWindowVisible},
    },
    core::PCWSTR,
};

pub(super) struct DisplayClock {
    shared: Arc<Pulse>,
    arm: SyncSender<()>,
}

struct Pulse {
    origin: Instant,
    last_us: AtomicU64,
    hz: AtomicU32,
}

impl DisplayClock {
    pub(super) fn new(window: &gpui::Window) -> Self {
        let shared = Arc::new(Pulse {
            origin: Instant::now(),
            last_us: AtomicU64::new(0),
            hz: AtomicU32::new(0),
        });
        let (arm, wake) = sync_channel(1);
        if let Ok(RawWindowHandle::Win32(raw)) =
            HasWindowHandle::window_handle(window).map(|h| h.as_raw())
        {
            let hwnd = raw.hwnd.get();
            let pulse = shared.clone();
            // Dropping the sender wakes the parked worker. Never join a blocked
            // driver on the UI thread, or retain any pointer into GPUI state.
            let _ = thread::Builder::new()
                .name("paperwing-display".into())
                .spawn(move || run(HWND(hwnd as _), &pulse, wake));
        }
        Self { shared, arm }
    }

    pub(super) fn arm(&self) {
        // A single pending wake covers every animated row in the window.
        let _ = self.arm.try_send(());
    }

    pub(super) fn tick(&self) -> Option<u64> {
        let last = self.shared.last_us.load(Ordering::Acquire);
        let now = self.shared.origin.elapsed().as_micros() as u64;
        fresh_pulse(last, now, self.refresh_hz())
    }

    pub(super) fn refresh_hz(&self) -> u32 {
        self.shared.hz.load(Ordering::Relaxed)
    }
}

// A sleeping panel or stalled driver must not block GPUI's own clock.
fn fresh_pulse(last: u64, now: u64, hz: u32) -> Option<u64> {
    let timeout_us = (3_000_000 / hz.max(1) as u64).clamp(12_000, 125_000);
    (last != 0 && now.saturating_sub(last) < timeout_us).then_some(last)
}

fn visible_monitor(hwnd: HWND) -> Option<HMONITOR> {
    let mut owner = 0;
    // HWND is only an opaque identifier. It can disappear while waiting.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut owner));
        if owner != std::process::id()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
        {
            return None;
        }
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        (!monitor.is_invalid()).then_some(monitor)
    }
}

fn frequency(monitor: HMONITOR) -> u32 {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // The configured nominal frequency is diagnostic only. Fractional rates
    // and refresh changes are handled by the actual output's vblank signal.
    unsafe {
        if GetMonitorInfoW(monitor, (&raw mut info).cast()).as_bool()
            && EnumDisplaySettingsW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
            )
            .as_bool()
            && mode.dmDisplayFrequency > 1
        {
            return mode.dmDisplayFrequency;
        }
    }
    0
}

fn bind(monitor: HMONITOR) -> Option<(IDXGIFactory1, IDXGIOutput)> {
    // Factory and output both live and are released on the worker thread.
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
        for adapter_id in 0.. {
            let adapter = factory.EnumAdapters1(adapter_id).ok()?;
            for output_id in 0.. {
                let Ok(output) = adapter.EnumOutputs(output_id) else {
                    break;
                };
                if output
                    .GetDesc()
                    .is_ok_and(|d| d.Monitor == monitor && d.AttachedToDesktop.as_bool())
                {
                    return Some((factory, output));
                }
            }
        }
    }
    None
}

fn run(hwnd: HWND, pulse: &Pulse, wake: Receiver<()>) {
    let mut monitor = HMONITOR::default();
    let mut bound: Option<(IDXGIFactory1, IDXGIOutput)> = None;
    let mut recheck = Instant::now();
    while wake.recv().is_ok() {
        // Pipeline one extra wait so a render can rearm *during* the wait,
        // rather than skipping every other vblank. No timer runs when idle.
        let mut grace = true;
        let mut previous = None;
        while let Some(screen) = visible_monitor(hwnd) {
            let now = Instant::now();
            if screen != monitor || now >= recheck {
                let hz = frequency(screen);
                let old_hz = pulse.hz.swap(hz, Ordering::Relaxed);
                if screen != monitor
                    || hz != old_hz
                    || bound
                        .as_ref()
                        .is_none_or(|(factory, _)| !unsafe { factory.IsCurrent() }.as_bool())
                {
                    pulse.last_us.store(0, Ordering::Release);
                    monitor = screen;
                    bound = bind(screen);
                    previous = None;
                }
                recheck = now + Duration::from_secs(1);
            }
            let Some((_, output)) = &bound else { break };
            let result = unsafe { output.WaitForVBlank() };
            let time = pulse.origin.elapsed().as_micros() as u64;
            // Some virtual drivers immediately return success even when the
            // display is off. Back off until the next recheck; never spin.
            if result.is_err() || previous.is_some_and(|p| time - p < 500) {
                bound = None;
                recheck = Instant::now() + Duration::from_secs(1);
                break;
            }
            previous = Some(time);
            match wake.try_recv() {
                Ok(()) => grace = true,
                Err(TryRecvError::Empty) if grace => grace = false,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
            if visible_monitor(hwnd) != Some(screen) {
                continue;
            }
            pulse.last_us.store(time, Ordering::Release);
            // Asynchronous invalidation only; GPUI owns WM_PAINT and Present.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
        pulse.last_us.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::fresh_pulse;

    #[test]
    fn stalled_or_missing_output_yields_to_gpui() {
        assert_eq!(fresh_pulse(0, 1, 165), None);
        assert_eq!(fresh_pulse(10, 18_010, 165), Some(10));
        assert_eq!(fresh_pulse(10, 19_010, 165), None);
        assert_eq!(fresh_pulse(10, 19_010, 60), Some(10));
        assert_eq!(fresh_pulse(10, 125_010, 0), None);
    }
}
