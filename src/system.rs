//! Per-user Windows settings. Reading settings never creates a startup entry.
use anyhow::Result;
use std::{marker::PhantomData, rc::Rc};

#[cfg(windows)]
pub use windows::{set_startup, startup};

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
        os::windows::ffi::OsStrExt,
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
    const VALUE: *const u16 = w!("Peregrine Falcon");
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

    trait RunEntry {
        fn read(&self) -> Result<Option<Vec<u16>>>;
        fn write(&self, value: Option<&[u16]>) -> Result<()>;

        fn owns(&self, cmd: &[u16]) -> Result<bool> {
            let Some(current) = self.read()? else {
                return Ok(false);
            };
            // Compare the entire quoted command line, including the terminator.
            ensure!(current == cmd, CONFLICT);
            Ok(true)
        }

        fn change(&self, cmd: &[u16], enabled: bool) -> Result<()> {
            if self.owns(cmd)? != enabled {
                self.write(enabled.then_some(cmd))?;
                ensure!(self.owns(cmd)? == enabled, "启动项已被其他程序更改");
            }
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
        fn read(&self) -> Result<Option<Vec<u16>>> {
            let mut value = [0u16; MAX_COMMAND + 1];
            let mut bytes = size_of_val(&value) as u32;
            let mut kind = 0;
            let result = unsafe {
                RegQueryValueExW(
                    self.0,
                    VALUE,
                    null(),
                    &mut kind,
                    value.as_mut_ptr().cast(),
                    &mut bytes,
                )
            };
            match result {
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA => anyhow::bail!(CONFLICT),
                code => check(code).context("无法读取当前用户的启动项")?,
            }
            ensure!(kind == REG_SZ && bytes.is_multiple_of(2), CONFLICT);
            Ok(Some(value[..bytes as usize / 2].to_vec()))
        }

        fn write(&self, value: Option<&[u16]>) -> Result<()> {
            let result = unsafe {
                match value {
                    Some(cmd) => RegSetValueExW(
                        self.0,
                        VALUE,
                        0,
                        REG_SZ,
                        cmd.as_ptr().cast(),
                        size_of_val(cmd) as u32,
                    ),
                    None => RegDeleteValueW(self.0, VALUE),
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
            writes: Cell<usize>,
            deny: Cell<bool>,
        }

        impl RunEntry for Mock {
            fn read(&self) -> Result<Option<Vec<u16>>> {
                Ok(self.value.borrow().clone())
            }

            fn write(&self, value: Option<&[u16]>) -> Result<()> {
                ensure!(!self.deny.get(), "模拟拒绝写入");
                self.writes.set(self.writes.get() + 1);
                self.value.replace(value.map(<[u16]>::to_vec));
                Ok(())
            }
        }

        #[test]
        fn startup_only_modifies_the_exact_quoted_command() -> Result<()> {
            let key = Mock::default();
            let exe = r"C:\软件 💡\Peregrine Falcon.exe";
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
                assert_eq!(key.read()?, Some(value));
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
