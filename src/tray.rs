//! One Windows notification icon for the existing GPUI window. Hiding the
//! HWND leaves the view, profile owner and transfer workers alive. The window
//! subclass stores no Rust pointers or borrows across reentrant Win32 calls.
mod clipboard;

#[cfg(not(feature = "frame-trace"))]
pub(crate) use clipboard::take_clipboard;
use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

const TRAY: u32 = WM_APP + 61;
const REVEAL: u32 = WM_APP + 62;
#[cfg(feature = "frame-trace")]
const QA_CLIPBOARD: u32 = WM_APP + 94;
#[cfg(feature = "frame-trace")]
thread_local! { static SAMPLE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(feature = "frame-trace")]
pub(crate) fn take_clipboard() -> Option<String> {
    match SAMPLE.take() {
        1 => Some("https://downloads.invalid/clipboard-fixture.zip".into()),
        2 => Some("ordinary text".into()),
        _ => clipboard::take_clipboard(),
    }
}
const ICON: u32 = 1;
const SUBCLASS: usize = 0x5046;
const OPEN: i32 = 1;
const QUIT: i32 = 2;
const CLOSE_PREF: *const u16 = w!("PeregrineFalcon.CloseToTray");
const QUIT_ONCE: *const u16 = w!("PeregrineFalcon.ExplicitExit");
const PROFILE: *const u16 = w!("PeregrineFalcon.Profile");
const KEY_SELECT: u32 = NIN_SELECT | NINF_KEY;

fn handle(window: &Window) -> Option<HWND> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(raw) => Some(raw.hwnd.get() as HWND),
        _ => None,
    }
}

pub fn profile_id(path: &Path) -> usize {
    let mut key = DefaultHasher::new();
    path.canonicalize()
        .unwrap_or_else(|_| path.to_owned())
        .to_string_lossy()
        .to_lowercase()
        .hash(&mut key);
    (key.finish() as usize).max(1)
}

pub fn wake_existing(key: usize) -> bool {
    // The same profile lock can still be held by an older, hidden window.
    for title in [w!("Paperwing"), w!("Peregrine Falcon")] {
        unsafe {
            let mut hwnd = null_mut();
            loop {
                hwnd = FindWindowExW(null_mut(), hwnd, std::ptr::null(), title);
                if hwnd.is_null() {
                    break;
                }
                if GetPropW(hwnd, PROFILE) as usize == key {
                    let mut pid = 0;
                    GetWindowThreadProcessId(hwnd, &mut pid);
                    if pid != 0 {
                        AllowSetForegroundWindow(pid);
                    }
                    return PostMessageW(hwnd, REVEAL, 0, 0) != 0;
                }
            }
        }
    }
    false
}

pub fn install(window: &Window, profile: usize, close_to_tray: bool) {
    let Some(hwnd) = handle(window) else { return };
    // Called on GPUI's window thread. The class owns its icon for the life
    // of the process. Explorer copies that icon and we never destroy it.
    unsafe {
        let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
        if taskbar == 0
            || SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS, taskbar as usize) == 0
        {
            return;
        }
        SetPropW(hwnd, PROFILE, profile as _);
        set_close_behavior(window, close_to_tray);
        ensure_icon(hwnd);
    }
}

pub fn set_close_behavior(window: &Window, enabled: bool) {
    if let Some(hwnd) = handle(window) {
        unsafe {
            if enabled {
                SetPropW(hwnd, CLOSE_PREF, std::ptr::dangling_mut());
            } else {
                RemovePropW(hwnd, CLOSE_PREF);
            }
        }
    }
}

/// Only subscribe on the main window with our message handler installed.
pub(crate) fn watch_clipboard(window: &Window, enabled: bool) -> bool {
    if !enabled {
        clipboard::stop();
        return true;
    }
    handle(window).is_some_and(|hwnd| {
        let installed = unsafe { !GetPropW(hwnd, PROFILE).is_null() };
        installed && clipboard::start(hwnd)
    })
}

pub fn take_explicit_quit(window: &Window) -> bool {
    handle(window).is_some_and(|hwnd| unsafe { !RemovePropW(hwnd, QUIT_ONCE).is_null() })
}

pub fn request_minimize(window: &mut Window) {
    if !handle(window).is_some_and(|hwnd| unsafe {
        PostMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0) != 0
    }) {
        window.minimize_window();
    }
}

pub fn parked(window: &Window) -> bool {
    handle(window).is_some_and(|hwnd| unsafe { IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 })
}

pub fn request_close(window: &mut Window) {
    // Native caption controls also post WM_CLOSE. Keep the two paths identical.
    if !handle(window).is_some_and(|hwnd| unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) != 0 }) {
        window.remove_window();
    }
}

pub fn show(window: &Window) {
    if !handle(window).is_some_and(|hwnd| unsafe {
        !GetPropW(hwnd, PROFILE).is_null() && PostMessageW(hwnd, REVEAL, 0, 0) != 0
    }) {
        window.activate_window();
    }
}

fn identity(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON,
        ..Default::default()
    }
}

fn tray_text<const N: usize>(text: &str) -> [u16; N] {
    let mut field = [0; N];
    for (slot, unit) in field
        .iter_mut()
        .take(N.saturating_sub(1))
        .zip(text.encode_utf16())
    {
        *slot = unit;
    }
    field
}

fn notification(hwnd: HWND, success: bool, count: usize) -> NOTIFYICONDATAW {
    // No filenames, URLs, paths or error details on the user's lock screen.
    let (kind, outcome) = if success {
        (NIIF_INFO, "已完成")
    } else {
        (NIIF_WARNING, "下载失败")
    };
    NOTIFYICONDATAW {
        uFlags: NIF_INFO,
        // The app's independent sound preference owns download feedback.
        dwInfoFlags: kind | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME,
        szInfoTitle: tray_text(crate::TITLE),
        szInfo: tray_text(&format!("{count} 个任务{outcome}")),
        ..identity(hwnd)
    }
}

pub fn notify(window: &Window, success: bool, count: usize) -> anyhow::Result<()> {
    if count == 0 {
        return Ok(());
    }
    let hwnd = handle(window).ok_or_else(|| anyhow::anyhow!("无法取得通知窗口"))?;
    let data = notification(hwnd, success, count);
    send_notice(hwnd, &data)
}

fn send_notice(hwnd: HWND, data: &NOTIFYICONDATAW) -> anyhow::Result<()> {
    // Only reuse an installed subclass. If Explorer has just restarted, try
    // restoring this exact icon before resending the notification once.
    let sent = unsafe {
        !GetPropW(hwnd, PROFILE).is_null()
            && (Shell_NotifyIconW(NIM_MODIFY, data) != 0
                || (ensure_icon(hwnd) && Shell_NotifyIconW(NIM_MODIFY, data) != 0))
    };
    anyhow::ensure!(sent, "无法发送系统托盘通知");
    Ok(())
}

fn ensure_icon(hwnd: HWND) -> bool {
    // Confirm a working restore path before hiding. This also recovers if
    // Explorer was restarted or temporarily unavailable at app startup.
    unsafe {
        let icon = GetClassLongPtrW(hwnd, GCLP_HICON) as HICON;
        if icon.is_null() {
            return false;
        }
        let mut data = identity(hwnd);
        data.hIcon = icon;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = TRAY;
        data.szTip = tray_text(&format!("{} · 单击打开，右键退出", crate::TITLE));
        if Shell_NotifyIconW(NIM_MODIFY, &data) != 0 {
            return true;
        }
        if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
            return false;
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        Shell_NotifyIconW(NIM_SETVERSION, &data);
        true
    }
}

fn restore(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        if IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOW);
        }
        BringWindowToTop(hwnd);
        // Respect Windows' foreground lock when the user is in another app.
        if SetForegroundWindow(hwnd) == 0 && GetForegroundWindow() != hwnd {
            // Show the confirmation above ordinary windows without injecting
            // input or leaving the restored window permanently topmost.
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
            if GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0
                && SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags) != 0
            {
                SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            }
            FlashWindowEx(&FLASHWINFO {
                cbSize: size_of::<FLASHWINFO>() as u32,
                hwnd,
                dwFlags: FLASHW_TRAY,
                uCount: 3,
                dwTimeout: 0,
            });
        }
    }
}

fn hide(hwnd: HWND) -> bool {
    if !ensure_icon(hwnd) {
        return false;
    }
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
    }
    true
}

fn menu(hwnd: HWND, position: WPARAM, modern: bool) {
    unsafe {
        let mut at = POINT {
            x: position as i16 as i32,
            y: (position >> 16) as i16 as i32,
        };
        if !modern || (at.x == -1 && at.y == -1) {
            GetCursorPos(&mut at);
        }
        let popup = CreatePopupMenu();
        if popup.is_null() {
            restore(hwnd);
            return;
        }
        AppendMenuW(popup, MF_STRING, OPEN as usize, w!("打开主窗口"));
        AppendMenuW(popup, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(popup, MF_STRING, QUIT as usize, w!("退出 Paperwing"));
        SetMenuDefaultItem(popup, OPEN as u32, 0);
        SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(
            popup,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_BOTTOMALIGN,
            at.x,
            at.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(popup);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        match choice {
            OPEN => restore(hwnd),
            QUIT => {
                // Explicit exit bypasses the close-to-tray preference. GPUI
                // still tears down the window and drains the normal session.
                let previous = RemovePropW(hwnd, CLOSE_PREF);
                SetPropW(hwnd, QUIT_ONCE, std::ptr::dangling_mut());
                if PostMessageW(hwnd, WM_CLOSE, 0, 0) == 0 {
                    RemovePropW(hwnd, QUIT_ONCE);
                    if !previous.is_null() {
                        SetPropW(hwnd, CLOSE_PREF, previous);
                    }
                    restore(hwnd);
                }
            }
            _ => {
                Shell_NotifyIconW(NIM_SETFOCUS, &identity(hwnd));
            }
        }
    }
}

fn routes_to_tray(message: u32, preference: bool) -> bool {
    // Explorer owns minimization and restore, even when "close to tray" is on.
    message == WM_CLOSE && preference
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    taskbar: usize,
) -> LRESULT {
    // The subclass is installed only on this process's one GPUI main HWND.
    // Keep its destruction and input processing on the creating thread.
    unsafe {
        match msg {
            WM_DESTROY => {
                clipboard::stop();
                RemoveWindowSubclass(hwnd, Some(window_proc), id);
                RemovePropW(hwnd, PROFILE);
                RemovePropW(hwnd, QUIT_ONCE);
                RemovePropW(hwnd, CLOSE_PREF);
                Shell_NotifyIconW(NIM_DELETE, &identity(hwnd));
            }
            WM_CLIPBOARDUPDATE => {
                clipboard::changed(hwnd);
                return 0;
            }
            #[cfg(feature = "frame-trace")]
            QA_CLIPBOARD
                if std::env::var_os("PEREGRINE_NO_CLIPBOARD").is_some()
                    && std::env::var_os("PEREGRINE_HOME").is_some()
                    && std::env::var("PEREGRINE_QA_CLIPBOARD_EVENTS").as_deref() == Ok("1") =>
            {
                SAMPLE.set(wp);
                return 0;
            }
            TRAY => {
                let modern = ((lp as u32) >> 16) == ICON;
                if modern || wp == ICON as usize {
                    match lp as u32 & 0xffff {
                        NIN_SELECT | KEY_SELECT | NIN_BALLOONUSERCLICK | WM_LBUTTONUP
                        | WM_LBUTTONDBLCLK => restore(hwnd),
                        WM_CONTEXTMENU => menu(hwnd, wp, modern),
                        WM_RBUTTONUP if !modern => menu(hwnd, wp, false),
                        _ => {}
                    }
                }
                return 0;
            }
            REVEAL => {
                restore(hwnd);
                return 0;
            }
            WM_CLOSE if routes_to_tray(msg, !GetPropW(hwnd, CLOSE_PREF).is_null()) => {
                // Keep a reachable taskbar window if Explorer is unavailable.
                if !hide(hwnd) {
                    ShowWindow(hwnd, SW_MINIMIZE);
                }
                return 0;
            }
            _ if msg as usize == taskbar => {
                if !ensure_icon(hwnd) && IsWindowVisible(hwnd) == 0 {
                    restore(hwnd);
                }
                return 0;
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_minimize_is_never_an_exit_or_tray_gesture() {
        for preference in [false, true] {
            assert!(!routes_to_tray(WM_SYSCOMMAND, preference));
            assert!(!routes_to_tray(WM_SIZE, preference));
            assert_eq!(routes_to_tray(WM_CLOSE, preference), preference);
        }
    }

    #[test]
    fn notification_keeps_identity_omits_private_data_and_stays_silent() {
        let hwnd = std::ptr::dangling_mut();
        for (success, kind, outcome) in [
            (true, NIIF_INFO, "已完成"),
            (false, NIIF_WARNING, "下载失败"),
        ] {
            let data = notification(hwnd, success, 23);
            let id = (data.hWnd, data.uID, data.uFlags);
            let fields = (data.szInfoTitle, data.szInfo, data.dwInfoFlags);
            assert_eq!(id, (hwnd, ICON, NIF_INFO));
            assert_eq!(fields.0, tray_text("Paperwing"));
            assert_eq!(fields.1, tray_text(&format!("23 个任务{outcome}")));
            assert_eq!(fields.2, kind | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME);
        }
    }

    #[test]
    fn text_always_leaves_room_for_terminator() {
        assert_eq!(tray_text::<3>("long"), [b'l' as u16, b'o' as u16, 0]);
        assert_eq!(tray_text::<3>("短"), ['短' as u16, 0, 0]);
    }
}
