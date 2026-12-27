//! The window procedure records only a sequence number. GPUI's existing
//! update loop consumes it on the same thread, outside the window procedure.
use std::cell::Cell;
use windows_sys::{
    Win32::{
        Foundation::{HGLOBAL, HWND},
        System::{
            DataExchange::{
                AddClipboardFormatListener, CloseClipboard, GetClipboardData, GetClipboardOwner,
                GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
                RegisterClipboardFormatW, RemoveClipboardFormatListener,
            },
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::CF_UNICODETEXT,
        },
        UI::WindowsAndMessaging::GetWindowThreadProcessId,
    },
    core::w,
};

const TEXT: u32 = CF_UNICODETEXT as u32;
const MAX_TEXT: usize = 64 * 1024;
const ATTEMPTS: u8 = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Privacy {
    exclude: [u32; 2],
    permissions: [u32; 2],
}

impl Privacy {
    fn register() -> Option<Self> {
        let formats = unsafe {
            Self {
                exclude: [
                    RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing")),
                    RegisterClipboardFormatW(w!("Clipboard Viewer Ignore")),
                ],
                permissions: [
                    RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory")),
                    RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")),
                ],
            }
        };
        (!formats.exclude.contains(&0) && !formats.permissions.contains(&0)).then_some(formats)
    }

    fn allows(self, available: impl Fn(u32) -> bool, flag: impl Fn(u32) -> Option<u32>) -> bool {
        self.exclude.into_iter().all(|id| !available(id))
            && self
                .permissions
                .into_iter()
                .all(|id| !available(id) || flag(id) == Some(1))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Watch {
    hwnd: HWND,
    privacy: Privacy,
    sequence: u32,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Pending(u8),
    Reading,
}

thread_local! {
    static WATCH: Cell<Option<Watch>> = const { Cell::new(None) };
}

pub(super) fn start(hwnd: HWND) -> bool {
    if let Some(active) = WATCH.get() {
        return active.hwnd == hwnd;
    }
    let Some(privacy) = Privacy::register() else {
        return false;
    };
    if unsafe { AddClipboardFormatListener(hwnd) } == 0 {
        return false;
    }
    // Baseline after registration so even a queued notification cannot
    // cause the pre-existing clipboard contents to be read.
    WATCH.set(Some(Watch {
        hwnd,
        privacy,
        sequence: unsafe { GetClipboardSequenceNumber() },
        state: State::Idle,
    }));
    true
}

pub(super) fn stop() {
    if let Some(watch) = WATCH.take() {
        unsafe { RemoveClipboardFormatListener(watch.hwnd) };
    }
}

pub(super) fn changed(hwnd: HWND) {
    if let Some(mut watch) = WATCH.get()
        && hwnd == watch.hwnd
    {
        watch.note(unsafe { GetClipboardSequenceNumber() });
        WATCH.set(Some(watch));
    }
}

impl Watch {
    fn note(&mut self, sequence: u32) {
        if sequence == 0 {
            self.state = State::Idle;
        } else if sequence != self.sequence {
            self.sequence = sequence;
            self.state = State::Pending(ATTEMPTS);
        }
    }
}

struct Busy;

pub(crate) fn take_clipboard() -> Option<String> {
    poll(|watch| {
        let clipboard = Open::acquire(watch.hwnd)?;
        Ok(clipboard.read(watch))
    })
}

fn poll(read: impl FnOnce(Watch) -> Result<Option<String>, Busy>) -> Option<String> {
    let mut watch = WATCH.get()?;
    let State::Pending(attempts) = watch.state else {
        return None;
    };
    // Delayed rendering can pump more messages. Never hold a borrow across
    // Win32 calls or deliver a result superseded by another copy or disable.
    watch.state = State::Reading;
    WATCH.set(Some(watch));
    let result = read(watch);
    if WATCH.get() != Some(watch) {
        return None;
    }
    watch.state = if result.is_err() && attempts > 1 {
        State::Pending(attempts - 1)
    } else {
        State::Idle
    };
    WATCH.set(Some(watch));
    result.ok().flatten()
}

// GPUI itself can write with OpenClipboard(NULL). Accept only an owner
// that can be positively identified as another process.
fn external(pid: u32) -> bool {
    pid != 0 && pid != std::process::id()
}

struct Open;
impl Open {
    fn acquire(hwnd: HWND) -> Result<Self, Busy> {
        if unsafe { OpenClipboard(hwnd) } == 0 {
            Err(Busy)
        } else {
            Ok(Self)
        }
    }

    fn read(&self, watch: Watch) -> Option<String> {
        let mut pid = 0;
        unsafe {
            if GetClipboardSequenceNumber() != watch.sequence {
                return None;
            }
            let owner = GetClipboardOwner();
            if owner.is_null() || GetWindowThreadProcessId(owner, &mut pid) == 0 || !external(pid) {
                return None;
            }
        }
        let available = |format| unsafe { IsClipboardFormatAvailable(format) != 0 };
        let flag = |format| {
            self.block(format, 4, |bytes| {
                Some(u32::from_le_bytes(bytes.try_into().ok()?))
            })
        };
        if !available(TEXT) || !watch.privacy.allows(available, flag) {
            return None;
        }
        self.block(TEXT, (MAX_TEXT + 1) * 2, decode_text)
    }

    fn block<T>(
        &self,
        format: u32,
        limit: usize,
        decode: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Option<T> {
        // The clipboard owns the HGLOBAL. Bound access by both GlobalSize
        // and our cap, and finish decoding before releasing the lock.
        unsafe {
            let handle = GetClipboardData(format);
            if handle.is_null() {
                return None;
            }
            let size = GlobalSize(handle).min(limit);
            let data = GlobalLock(handle).cast::<u8>();
            if data.is_null() {
                return None;
            }
            let _lock = Locked(handle);
            decode(std::slice::from_raw_parts(data, size))
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

struct Locked(HGLOBAL);
impl Drop for Locked {
    fn drop(&mut self) {
        unsafe { GlobalUnlock(self.0) };
    }
}

fn decode_text(bytes: &[u8]) -> Option<String> {
    let (pairs, _) = bytes.as_chunks::<2>();
    let words = pairs.iter().copied().map(u16::from_le_bytes);
    let mut text = String::new();
    for ch in char::decode_utf16(words) {
        match ch.ok()? {
            '\0' => return (!text.is_empty()).then_some(text),
            ch => text.push(ch),
        }
        if text.len() > MAX_TEXT {
            return None;
        }
    }
    None // Missing terminator, including a truncated oversized allocation.
}

#[cfg(test)]
mod tests {
    use super::*;

    // No window, listener, or real clipboard is used by these tests.
    const FORMATS: Privacy = Privacy {
        exclude: [1, 2],
        permissions: [3, 4],
    };

    fn enable(sequence: u32) {
        WATCH.set(Some(Watch {
            hwnd: std::ptr::null_mut(),
            privacy: FORMATS,
            sequence,
            state: State::Idle,
        }));
    }

    fn update(sequence: u32) {
        let mut watch = WATCH.get().unwrap();
        watch.note(sequence);
        WATCH.set(Some(watch));
    }

    fn assert_idle() {
        assert!(poll(|_| panic!("unexpected clipboard read")).is_none());
    }

    #[test]
    fn consumes_only_the_latest_new_sequence_once() {
        enable(43);
        assert_idle();
        update(43);
        assert_idle();
        update(44);
        update(45);
        update(45);
        let result = poll(|watch| {
            assert_eq!(watch.sequence, 45);
            assert_idle();
            Ok(Some("fresh".into()))
        });
        assert_eq!(result.as_deref(), Some("fresh"));
        update(0);
        update(45);
        assert_idle();
    }

    #[test]
    fn retries_only_busy_reads_and_never_waits_or_spins() {
        enable(u32::MAX);
        update(1);
        for remaining in (1..=ATTEMPTS).rev() {
            update(1);
            assert!(WATCH.get().unwrap().state == State::Pending(remaining));
            assert!(poll(|_| Err(Busy)).is_none());
        }
        update(1);
        assert_idle();
        update(2);
        assert!(poll(|_| Err(Busy)).is_none());
        assert!(poll(|_| Ok(None)).is_none());
        assert_idle();
        update(3);
        assert!(poll(|_| Err(Busy)).is_none());
        assert_eq!(poll(|_| Ok(Some("ok".into()))).as_deref(), Some("ok"));
        assert_idle();
    }

    #[test]
    fn replacement_or_disable_during_render_discards_result() {
        enable(1);
        update(2);
        assert!(
            poll(|_| {
                update(3);
                Ok(Some("obsolete".into()))
            })
            .is_none()
        );
        assert!(
            poll(|watch| {
                assert_eq!(watch.sequence, 3);
                WATCH.take();
                enable(3);
                Ok(Some("stale".into()))
            })
            .is_none()
        );
        assert_idle();
        update(4);
        WATCH.take();
        assert_idle();
    }

    #[test]
    fn requires_a_known_external_owner_and_honors_privacy_formats() {
        assert!(!external(0));
        assert!(!external(std::process::id()));
        assert!(external(if std::process::id() == 1 { 2 } else { 1 }));
        assert!(FORMATS.allows(|_| false, |_| unreachable!()));
        for marker in FORMATS.exclude {
            assert!(!FORMATS.allows(|id| id == marker, |_| unreachable!()));
        }
        for permission in FORMATS.permissions {
            let available = |id| id == permission;
            for denied in [None, Some(0), Some(2)] {
                assert!(!FORMATS.allows(available, |_| denied));
            }
            assert!(FORMATS.allows(available, |_| Some(1)));
        }
    }

    #[test]
    fn accepts_only_bounded_terminated_valid_utf16() {
        let encode = |text: &str| {
            text.encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        let text = "https://example.org/文件📦.zip";
        assert_eq!(
            decode_text(&encode(&format!("{text}\0pad"))).as_deref(),
            Some(text)
        );
        for invalid in [
            vec![],
            vec![0],
            vec![0, 0],
            vec![0, 216, 0, 0],
            encode(text),
        ] {
            assert!(decode_text(&invalid).is_none());
        }
        let full = "a".repeat(MAX_TEXT);
        assert_eq!(
            decode_text(&encode(&format!("{full}\0"))).as_deref(),
            Some(full.as_str())
        );
        assert!(decode_text(&encode(&format!("{full}b\0"))).is_none());
        assert!(decode_text(&encode(&format!("{}\0", "好".repeat(MAX_TEXT / 3 + 1)))).is_none());
    }
}
