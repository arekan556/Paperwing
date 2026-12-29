use std::{
    cell::Cell,
    sync::LazyLock,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use util::ResultExt;
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo},
    System::Performance::QueryPerformanceFrequency,
};

static QPC_TICKS_PER_SECOND: LazyLock<u64> = LazyLock::new(|| {
    let mut frequency = 0;
    unsafe { QueryPerformanceFrequency(&mut frequency) }
        .map(|()| frequency.max(0) as u64)
        .unwrap_or_default()
});

const VSYNC_INTERVAL_THRESHOLD: Duration = Duration::from_millis(1);
const MAX_VSYNC_INTERVAL: Duration = Duration::from_millis(125);
const DEFAULT_VSYNC_INTERVAL: Duration = Duration::from_nanos(16_666_667); // 60 Hz

pub(crate) struct VSyncProvider {
    fallback: Cell<(Instant, Duration)>,
}

impl VSyncProvider {
    pub(crate) fn new() -> Self {
        let interval = get_dwm_interval()
            .context("Failed to get DWM interval")
            .log_err()
            .unwrap_or(DEFAULT_VSYNC_INTERVAL);
        Self {
            fallback: Cell::new((Instant::now(), interval)),
        }
    }

    pub(crate) fn wait_for_vsync(&self) {
        let vsync_start = Instant::now();
        let wait_succeeded = unsafe { DwmFlush().is_ok() };
        let (checked, interval) = self.fallback.get();
        let Some(mut delay) = fallback_delay(wait_succeeded, vsync_start.elapsed(), interval)
        else {
            return;
        };

        // A mode change can invalidate the cached period. Only query DWM on
        // the fallback path and include the query itself in this frame's wait.
        if checked.elapsed() >= Duration::from_secs(1) {
            let interval = get_dwm_interval().unwrap_or(interval);
            self.fallback.set((Instant::now(), interval));
            delay = interval.saturating_sub(vsync_start.elapsed());
        }
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
    }
}

fn fallback_delay(wait_succeeded: bool, elapsed: Duration, interval: Duration) -> Option<Duration> {
    // DwmFlush can return immediately for an occluded or disconnected display.
    // Even a failure longer than the old period must recheck a stale rate.
    (!wait_succeeded || elapsed < VSYNC_INTERVAL_THRESHOLD)
        .then(|| interval.saturating_sub(elapsed))
}

fn get_dwm_interval() -> Result<Duration> {
    let mut timing_info = DWM_TIMING_INFO {
        cbSize: std::mem::size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    unsafe { DwmGetCompositionTimingInfo(HWND::default(), &mut timing_info) }?;
    Ok(refresh_interval(
        timing_info.qpcRefreshPeriod,
        *QPC_TICKS_PER_SECOND,
        timing_info.rateRefresh.uiNumerator,
        timing_info.rateRefresh.uiDenominator,
    ))
}

fn refresh_interval(period: u64, frequency: u64, numerator: u32, denominator: u32) -> Duration {
    // Some drivers report a rate (e.g. 60) in qpcRefreshPeriod. The fallback
    // rate is a fraction of Hz, so divide only after converting to nanoseconds.
    let duration = |ticks: u64, per_second: u64| -> Option<Duration> {
        let nanos = (u128::from(ticks) * 1_000_000_000).checked_div(u128::from(per_second))?;
        let interval = Duration::from_nanos(nanos.try_into().ok()?);
        (VSYNC_INTERVAL_THRESHOLD..=MAX_VSYNC_INTERVAL)
            .contains(&interval)
            .then_some(interval)
    };
    duration(period, frequency)
        .or_else(|| duration(denominator.into(), numerator.into()))
        .unwrap_or(DEFAULT_VSYNC_INTERVAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bogus_qpc_period_uses_the_fractional_refresh_rate() {
        assert_eq!(
            refresh_interval(60, 10_000_000, 60_000, 1_001),
            Duration::from_nanos(16_683_333)
        );
        assert_eq!(
            refresh_interval(0, 0, 165, 1),
            Duration::from_nanos(6_060_606)
        );
    }

    #[test]
    fn qpc_preserves_fractional_ticks_per_microsecond() {
        assert_eq!(
            refresh_interval(192_000, 19_200_000, 60, 1),
            Duration::from_millis(10)
        );
    }

    #[test]
    fn malformed_timings_leave_a_bounded_fallback() {
        for (period, frequency, numerator, denominator) in [
            (0, 0, 0, 0),
            (0, 10_000_000, 60, 0),
            (u64::MAX, 1, 1, u32::MAX),
            (0, 10_000_000, 10_000, 1),
        ] {
            assert_eq!(
                refresh_interval(period, frequency, numerator, denominator),
                DEFAULT_VSYNC_INTERVAL
            );
        }
    }

    #[test]
    fn failed_or_early_flush_only_waits_the_remaining_time() {
        let frame = Duration::from_millis(8);
        assert_eq!(
            fallback_delay(false, Duration::from_millis(5), frame),
            Some(Duration::from_millis(3))
        );
        assert_eq!(
            fallback_delay(false, Duration::from_millis(12), frame),
            Some(Duration::ZERO)
        );
        assert_eq!(
            fallback_delay(true, Duration::from_micros(500), frame),
            Some(Duration::from_micros(7_500))
        );
        assert_eq!(fallback_delay(true, Duration::from_millis(5), frame), None);
    }
}
