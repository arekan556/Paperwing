//! The first line names the current phase. Further lines are session counters.
use super::{Instant, Status, Task, error_detail, rates};
use crate::model::{
    BtDiagnostics, Ed2kDiagnostics, HttpDiagnostics, KadState, PeerPhase, TransferDiagnostics,
};

pub(super) fn status_line(t: &Task, reading: rates::Reading, now: Instant) -> String {
    // A queue entry or a saved task must never look like a live connection.
    match t.status {
        Status::Error => return error_detail(&t.error),
        Status::Removed => return "已移至回收站，本地文件保持不变".into(),
        Status::Complete => return "下载已完成，可以打开目录或校验文件".into(),
        Status::Paused => return "任务已暂停，点击继续下载即可恢复".into(),
        Status::Waiting => return "正在等待可用的下载位置".into(),
        Status::Seeding => return "文件已完成，正在上传".into(),
        Status::Active => {}
    }
    if t.peers == Some(PeerPhase::Checking) {
        return "正在校验本地文件".into();
    }
    let receiving = reading.download > 0 || t.speed > 0;
    match t.diagnostics {
        Some(TransferDiagnostics::Ed2k(sample)) => ed2k(sample, t.peers, now),
        Some(TransferDiagnostics::Bt(sample)) => bt(sample, t.peers, receiving),
        Some(TransferDiagnostics::Http(sample)) => http(sample, receiving),
        None => t.peer_status(reading.download).unwrap_or_else(|| {
            if receiving {
                "正在传输"
            } else {
                "正在等待数据"
            }
            .into()
        }),
    }
}

fn http(s: HttpDiagnostics, receiving: bool) -> String {
    let phase = match (s.cooling, receiving) {
        (true, true) => "站点冷却中，现有连接继续传输",
        (true, false) => "站点冷却中，暂缓新请求",
        (false, true) => "正在传输",
        (false, false) => "等待服务器返回数据",
    };
    format!(
        "{phase}\n智能并发目标 {}   ·   上限 {}\n慢连接接手 {} 次   ·   超时 {} 次   ·   重试 {} 次",
        s.target, s.limit, s.handoffs, s.stalls, s.retries
    )
}

fn bt(s: BtDiagnostics, peers: Option<PeerPhase>, receiving: bool) -> String {
    let phase = match peers {
        Some(PeerPhase::Resolving | PeerPhase::Metadata { .. }) => "正在获取种子信息",
        _ if s.connected > 0 && receiving => "正在接收文件数据",
        _ if s.connected > 0 => "已连接节点，等待数据",
        _ if s.connecting > 0 => "正在连接节点",
        _ => "正在查找节点",
    };
    format!(
        "{phase}\n已试 {} 次   ·   握手 {} 次\nTracker 应答 {} 个，返回 {} 个节点   ·   DHT {} 个\n已连接 {}   ·   连接中 {}   ·   排队 {}\nTCP 接通 {} 次   ·   uTP 接通 {} 次",
        s.attempts,
        s.handshakes,
        s.trackers,
        s.tracker_peers,
        s.dht_peers,
        s.connected,
        s.connecting,
        s.queued,
        s.tcp,
        s.utp
    )
}

fn ed2k(s: Ed2kDiagnostics, peers: Option<PeerPhase>, now: Instant) -> String {
    let phase = match peers {
        Some(PeerPhase::Ed2kRetry(n)) => format!("等待第 {n} 次重新找源"),
        _ if s.transferring > 0 => "正在接收文件数据".to_owned(),
        _ if s.queued > 0 => "等待上传位置".to_owned(),
        _ if s.connecting > 0 => "正在连接来源".to_owned(),
        _ if s.confirmed > 0 => "等待来源提供数据".to_owned(),
        _ => "正在查找来源".to_owned(),
    };
    let rank = match s.best_rank {
        Some(n) if s.queued > 0 => format!("   ·   最佳排位为第 {n} 位"),
        _ => String::new(),
    };
    let kad = match s.kad {
        KadState::Off => "Kad 未启用".to_owned(),
        KadState::Searching => "Kad 正在找源".to_owned(),
        KadState::NoBootstrap => "Kad 缺少引导节点".to_owned(),
        KadState::Unavailable => "Kad 暂不可用".to_owned(),
        KadState::Ready(n) => format!("Kad 找到 {n} 个来源"),
    };
    let mut detail = format!(
        "{phase}{rank}\n候选 {}   ·   连接中 {}   ·   已确认 {}\n排队 {}   ·   传输中 {}   ·   冷却 {}\n{kad}",
        s.candidates, s.connecting, s.confirmed, s.queued, s.transferring, s.cooling
    );
    if let Some(PeerPhase::Ed2k { tried, .. }) = peers {
        detail.push_str(&format!("   ·   已试 {tried} 次"));
    }
    // Rank indicates a remote queue position, never a wait duration. Use
    // only the scheduler's live deadline and expire it at the due instant.
    if let Some(at) = s.next_retry.filter(|at| *at > now) {
        let wait = at.duration_since(now);
        let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        detail.push_str(&format!("\n下次来源重试将在 {seconds} 秒后进行"));
    }
    detail
}
