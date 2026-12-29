//! Diagnostic only. Snapshot flip-chain feedback without waiting on DWM.
//! A repeated counter does not constitute another displayed frame.
use super::{DXGI_FRAME_STATISTICS, DirectXResources};
use std::{
    fs::File,
    io::{BufWriter, Write},
    time::Instant,
};

pub(super) struct Recorder {
    out: BufWriter<File>,
    start: Instant,
    began: Instant,
    shapes: usize,
    pub paths: usize,
    pub blurs: usize,
}

impl Recorder {
    pub(super) fn from_env() -> Option<Self> {
        let file = File::create_new(std::env::var_os("PAPERWING_PRESENT_TRACE")?).ok()?;
        let mut out = BufWriter::new(file);
        writeln!(out,"us,draw_us,present_us,result,fresh,width,height,paths,path_batches,blurs,submitted,stats_hr,observed,display_refresh,sync_refresh,sync_qpc").ok()?;
        let start = Instant::now();
        Some(Self {
            out,
            start,
            began: start,
            shapes: 0,
            paths: 0,
            blurs: 0,
        })
    }
    pub(super) fn begin(&mut self, shapes: usize) {
        self.began = Instant::now();
        self.shapes = shapes;
        self.paths = 0;
        self.blurs = 0;
    }
    pub(super) fn finish(&mut self, begin: Instant, result: i32, resources: &DirectXResources) {
        let end = Instant::now();
        let mut d = DXGI_FRAME_STATISTICS::default();
        // SAFETY: the swap chain lives for the entire draw and DXGI only
        // writes the supplied statistics struct. No flush or synchronous wait.
        let (submitted, status) = unsafe {
            (
                resources.swap_chain.GetLastPresentCount().unwrap_or(0),
                resources
                    .swap_chain
                    .GetFrameStatistics(&mut d)
                    .err()
                    .map_or(0, |err| err.code().0),
            )
        };
        let _ = writeln!(
            self.out,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            (end - self.start).as_micros(),
            (begin - self.began).as_micros(),
            (end - begin).as_micros(),
            result,
            crate::window::FRESH_SCENE.get() as u8,
            resources.width,
            resources.height,
            self.shapes,
            self.paths,
            self.blurs,
            submitted,
            status,
            d.PresentCount,
            d.PresentRefreshCount,
            d.SyncRefreshCount,
            d.SyncQPCTime
        );
        // Renderer lifetime may exceed that of the last application window.
        if self.out.buffer().len() > 1024 {
            let _ = self.out.flush();
        }
    }
}
