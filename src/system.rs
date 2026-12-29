//! Per-user Windows settings. Reading settings never creates a startup entry.
use anyhow::Result;
use std::{marker::PhantomData, rc::Rc};

#[cfg(windows)]
pub use windows::{set_startup, startup};

/// A Windows launcher can change the case reported by GetModuleFileNameW.
/// Never accept another installation, a different alias, or a case-sensitive
/// sibling that happens to share the same folded spelling.
#[cfg(windows)]
pub fn same_executable(a: &std::path::Path, b: &std::path::Path) -> bool {
    a.as_os_str() == b.as_os_str()
        || (a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
            && same_file::is_same_file(a, b).unwrap_or(false))
}

#[cfg(not(windows))]
pub fn startup() -> Result<bool> {
    anyhow::bail!("此系统暂不支持登录后启动")
}

#[cfg(not(windows))]
pub fn set_startup(_: bool) -> Result<()> {
    anyhow::bail!("此系统暂不支持登录后启动")
}

/// Windows associates execution requests with the issuing thread. Keep this
/// guard on GPUI's UI thread for its entire lifetime, including destruction.
pub struct Awake {
    active: bool,
    apply: fn(bool) -> Result<()>,
    thread: PhantomData<Rc<()>>,
}

impl Default for Awake {
    fn default() -> Self {
        Self {
            active: false,
            #[cfg(windows)]
            apply: windows::power,
            #[cfg(not(windows))]
            apply: |_| Ok(()),
            thread: PhantomData,
        }
    }
}

impl Awake {
    pub fn set(&mut self, enabled: bool) -> Result<()> {
        if self.active != enabled {
            (self.apply)(enabled)?;
            self.active = enabled;
        }
        Ok(())
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        let _ = self.set(false);
    }
}

#[cfg(windows)]
mod windows {
    use anyhow::{Context, Result, ensure};
    use std::{
        os::windows::ffi::{OsStrExt, OsStringExt},
        path::Path,
        ptr::{null, null_mut},
    };
    use windows_sys::{
        Win32::{
            Foundation::{
                ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
            },
            System::{
                Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState},
                Registry::*,
            },
        },
        core::w,
    };

    pub(super) fn power(enabled: bool) -> Result<()> {
        // Let the display sleep and respect explicit sleep requests.
        let flags = ES_CONTINUOUS | if enabled { ES_SYSTEM_REQUIRED } else { 0 };
        ensure!(
            unsafe { SetThreadExecutionState(flags) } != 0,
            "无法更改下载时的防休眠状态"
        );
        Ok(())
    }

    const RUN: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const MAX_COMMAND: usize = 260;
    const CONFLICT: &str = "同名启动项已被其他程序或安装位置占用";

    fn command(exe: &Path) -> Result<Vec<u16>> {
        ensure!(exe.is_absolute(), "启动路径必须是绝对路径");
        let quote = b'"' as u16;
        let mut cmd: Vec<_> = exe.as_os_str().encode_wide().collect();
        ensure!(!cmd.contains(&0) && !cmd.contains(&quote), "启动路径无效");
        ensure!(
            cmd.len() + 2 <= MAX_COMMAND,
            "安装路径超出 Windows 启动项长度限制，请移至更短的路径"
        );
        cmd.insert(0, quote);
        cmd.extend([quote, 0]);
        Ok(cmd)
    }

    #[derive(Clone, Copy)]
    enum Entry {
        Current,
        Legacy,
    }

    fn same_command(stored: &[u16], expected: &[u16]) -> bool {
        if stored == expected {
            return true;
        }
        let n = expected.len();
        if n < 4
            || stored.len() != n
            || stored[0] != expected[0]
            || stored[n - 2..] != expected[n - 2..]
        {
            return false;
        }
        let path =
            |v: &[u16]| std::path::PathBuf::from(std::ffi::OsString::from_wide(&v[1..n - 2]));
        super::same_executable(&path(stored), &path(expected))
    }

    impl Entry {
        fn name(self) -> *const u16 {
            match self {
                Self::Current => w!("Paperwing"),
                Self::Legacy => w!("Peregrine Falcon"),
            }
        }
    }

    trait RunEntry {
        fn read(&self, entry: Entry) -> Result<Option<Vec<u16>>>;
        fn write(&self, entry: Entry, value: Option<&[u16]>) -> Result<()>;

        fn owns(&self, cmd: &[u16]) -> Result<bool> {
            // Keep quotes and terminator exact. If case differs, verify file identity.
            // A separate installation under the old name can coexist with us.
            if let Some(current) = self.read(Entry::Current)? {
                ensure!(same_command(&current, cmd), CONFLICT);
                return Ok(true);
            }
            Ok(self
                .read(Entry::Legacy)?
                .is_some_and(|legacy| same_command(&legacy, cmd)))
        }

        fn change(&self, cmd: &[u16], enabled: bool) -> Result<()> {
            if self.owns(cmd)? == enabled {
                return Ok(());
            }
            if enabled {
                self.write(Entry::Current, Some(cmd))?;
            } else {
                // Never create or overwrite a legacy entry. Recheck each value
                // before removal, including when both names point to this exe.
                for entry in [Entry::Current, Entry::Legacy] {
                    if self
                        .read(entry)?
                        .is_some_and(|stored| same_command(&stored, cmd))
                    {
                        self.write(entry, None)?;
                    }
                }
            }
            ensure!(self.owns(cmd)? == enabled, "启动项已被其他程序更改");
            Ok(())
        }
    }

    struct RunKey(HKEY);
    impl Drop for RunKey {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn check(code: u32) -> Result<()> {
        if code != ERROR_SUCCESS {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
        Ok(())
    }

    impl RunKey {
        // Some(true) is the only operation allowed to create a missing Run key.
        fn open(change: Option<bool>) -> Result<Option<Self>> {
            let access = KEY_QUERY_VALUE | if change.is_some() { KEY_SET_VALUE } else { 0 };
            let mut key = null_mut();
            let status = unsafe {
                if change == Some(true) {
                    RegCreateKeyExW(
                        HKEY_CURRENT_USER,
                        RUN,
                        0,
                        null(),
                        REG_OPTION_NON_VOLATILE,
                        access,
                        null(),
                        &mut key,
                        null_mut(),
                    )
                } else {
                    RegOpenKeyExW(HKEY_CURRENT_USER, RUN, 0, access, &mut key)
                }
            };
            if change != Some(true) && matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
            {
                return Ok(None);
            }
            check(status).context("无法打开当前用户的启动项")?;
            Ok(Some(Self(key)))
        }
    }

    impl RunEntry for RunKey {
        fn read(&self, entry: Entry) -> Result<Option<Vec<u16>>> {
            let mut value = [0u16; MAX_COMMAND + 1];
            let mut bytes = size_of_val(&value) as u32;
            let mut kind = 0;
            let result = unsafe {
                RegQueryValueExW(
                    self.0,
                    entry.name(),
                    null(),
                    &mut kind,
                    value.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            match result {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA if matches!(entry, Entry::Legacy) => return Ok(None),
                ERROR_MORE_DATA => anyhow::bail!(CONFLICT),
                code => check(code).context("无法读取当前用户的启动项")?,
            }
            if kind != REG_SZ || !bytes.is_multiple_of(2) {
                ensure!(matches!(entry, Entry::Legacy), CONFLICT);
                return Ok(None);
            }
            Ok(Some(value[..bytes as usize / 2].to_vec()))
        }

        fn write(&self, entry: Entry, value: Option<&[u16]>) -> Result<()> {
            let result = unsafe {
                match value {
                    Some(cmd) => RegSetValueExW(
                        self.0,
                        entry.name(),
                        0,
                        REG_SZ,
                        cmd.as_ptr().cast(),
                        size_of_val(cmd) as u32,
                    ),
                    None => RegDeleteValueW(self.0, entry.name()),
                }
            };
            check(result).context("无法更改当前用户的启动项")
        }
    }

    pub fn startup() -> Result<bool> {
        let Some(key) = RunKey::open(None)? else {
            return Ok(false);
        };
        key.owns(&command(&std::env::current_exe()?)?)
    }

    pub fn set_startup(enabled: bool) -> Result<()> {
        let cmd = command(&std::env::current_exe()?)?;
        if let Some(key) = RunKey::open(Some(enabled))? {
            key.change(&cmd, enabled)?;
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::{Cell, RefCell};

        #[derive(Default)]
        struct Mock {
            value: RefCell<Option<Vec<u16>>>,
            legacy: RefCell<Option<Vec<u16>>>,
            writes: Cell<usize>,
            deny: Cell<bool>,
        }

        impl Mock {
            fn slot(&self, entry: Entry) -> &RefCell<Option<Vec<u16>>> {
                match entry {
                    Entry::Current => &self.value,
                    Entry::Legacy => &self.legacy,
                }
            }
        }

        impl RunEntry for Mock {
            fn read(&self, entry: Entry) -> Result<Option<Vec<u16>>> {
                Ok(self.slot(entry).borrow().clone())
            }

            fn write(&self, entry: Entry, value: Option<&[u16]>) -> Result<()> {
                ensure!(!self.deny.get(), "模拟拒绝写入");
                self.writes.set(self.writes.get() + 1);
                self.slot(entry).replace(value.map(<[u16]>::to_vec));
                Ok(())
            }
        }

        #[test]
        fn startup_only_modifies_the_exact_quoted_command() -> Result<()> {
            let key = Mock::default();
            let exe = r"C:\软件 💡\Paperwing.exe";
            let cmd = command(Path::new(exe))?;
            assert_eq!(String::from_utf16(&cmd)?, format!("\"{exe}\"\0"));
            assert!(!key.owns(&cmd)?);
            for enabled in [false, true, true, false, false] {
                key.change(&cmd, enabled)?;
                assert_eq!(key.owns(&cmd)?, enabled);
            }
            assert_eq!(key.writes.get(), 2);
            key.deny.set(true);
            assert!(key.change(&cmd, true).is_err());
            assert!(!key.owns(&cmd)?);
            Ok(())
        }

        #[test]
        fn mixed_case_launch_still_owns_only_the_exact_program() -> Result<()> {
            let temp = tempfile::tempdir()?;
            let original = temp.path().join("Paperwing.exe");
            std::fs::write(&original, b"local test")?;
            let different_case = temp.path().join("paperwing.exe");
            let key = Mock::default();
            key.value.replace(Some(command(&original)?));
            let cmd = command(&different_case)?;
            if different_case.exists() {
                assert!(key.owns(&cmd)?);
                key.change(&cmd, false)?;
                assert!(key.value.borrow().is_none());
                key.legacy.replace(Some(command(&original)?));
                assert!(key.owns(&cmd)?);
                key.change(&cmd, false)?;
                assert!(key.legacy.borrow().is_none());
            } else {
                std::fs::write(&different_case, b"different file")?;
                assert!(key.owns(&cmd).is_err());
            }
            let alias = temp.path().join("another.exe");
            std::fs::hard_link(&original, &alias)?;
            key.value.replace(Some(command(&alias)?));
            assert!(key.owns(&cmd).is_err());
            Ok(())
        }

        #[test]
        fn legacy_startup_is_reused_until_explicitly_disabled() -> Result<()> {
            let key = Mock::default();
            let cmd = command(Path::new(r"C:\软件\Paperwing.exe"))?;
            key.legacy.replace(Some(cmd.clone()));
            assert!(key.owns(&cmd)?);
            key.change(&cmd, true)?;
            assert_eq!(key.writes.get(), 0);
            key.change(&cmd, false)?;
            assert_eq!(key.read(Entry::Legacy)?, None);
            key.change(&cmd, true)?;
            assert_eq!(key.read(Entry::Current)?, Some(cmd.clone()));
            assert_eq!(key.read(Entry::Legacy)?, None);
            key.legacy.replace(Some(cmd.clone()));
            key.change(&cmd, false)?;
            assert_eq!(key.read(Entry::Current)?, None);
            assert_eq!(key.read(Entry::Legacy)?, None);
            Ok(())
        }

        #[test]
        fn separate_legacy_installations_and_arguments_are_never_changed() -> Result<()> {
            let key = Mock::default();
            let cmd = command(Path::new(r"C:\软件\Paperwing.exe"))?;
            for value in [
                command(Path::new(r"C:\软件\Peregrine Falcon.exe"))?,
                command(Path::new(r"D:\软件\Paperwing.exe"))?,
                "\"C:\\软件\\Paperwing.exe\" --other\0"
                    .encode_utf16()
                    .collect(),
                cmd[..cmd.len() - 1].to_vec(),
            ] {
                key.legacy.replace(Some(value.clone()));
                assert!(!key.owns(&cmd)?);
                for enabled in [false, true, false] {
                    key.change(&cmd, enabled)?;
                    assert_eq!(key.owns(&cmd)?, enabled);
                    assert_eq!(key.read(Entry::Legacy)?.as_ref(), Some(&value));
                }
            }
            Ok(())
        }

        #[test]
        fn foreign_and_malformed_commands_are_preserved() -> Result<()> {
            let key = Mock::default();
            let cmd = command(Path::new(r"C:\PF.exe"))?;
            for other in [
                "\"C:\\PF.exe\" --other\0",
                "\"D:\\PF.exe\"\0",
                "\"C:\\PF.exe\"\0extra",
                "\"C:\\PF.exe\"",
                "",
            ] {
                let value = other.encode_utf16().collect::<Vec<_>>();
                key.value.replace(Some(value.clone()));
                assert!(key.owns(&cmd).is_err());
                assert!(key.change(&cmd, true).is_err());
                assert!(key.change(&cmd, false).is_err());
                assert_eq!(key.read(Entry::Current)?, Some(value));
            }
            assert_eq!(key.writes.get(), 0);
            Ok(())
        }

        #[test]
        fn rejects_ambiguous_or_overlong_paths() {
            for path in ["PF.exe", "C:\\PF\0.exe", "C:\\x\" test.exe"] {
                assert!(command(Path::new(path)).is_err());
            }
            let at_limit = format!("C:\\{}.exe", "x".repeat(251));
            assert!(command(Path::new(&at_limit)).is_ok());
            assert!(command(Path::new(&format!("{at_limit}x"))).is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn power_transitions_are_idempotent_and_released_on_drop() -> Result<()> {
        thread_local!(static CALLS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) });
        let mut guard = Awake {
            apply: |enabled| {
                CALLS.with_borrow_mut(|calls| calls.push(enabled));
                Ok(())
            },
            ..Awake::default()
        };
        for state in [false, true, true, false, false, true] {
            guard.set(state)?;
        }
        drop(guard);
        CALLS.with_borrow(|calls| assert_eq!(calls, &[true, false, true, false]));
        Ok(())
    }

    #[test]
    fn failed_power_change_can_be_retried() -> Result<()> {
        let mut guard = Awake {
            apply: |_| anyhow::bail!("模拟失败"),
            ..Awake::default()
        };
        assert!(guard.set(true).is_err());
        assert!(!guard.active);
        guard.apply = |_| Ok(());
        guard.set(true)?;
        guard.apply = |_| anyhow::bail!("模拟失败");
        assert!(guard.set(false).is_err());
        assert!(guard.active);
        guard.apply = |_| Ok(());
        guard.set(false)?;
        assert!(!guard.active);
        Ok(())
    }
}
