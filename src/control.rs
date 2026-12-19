/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::model::Running;
use anyhow::{anyhow, bail, Result};
use sha2::{Digest, Sha256};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND,
    HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, ResetEvent, SetEvent, WaitForSingleObject,
};

const WAIT_ACCESS: u32 = 0x100000;
const SIGNAL_ACCESS: u32 = 2;
// Same lock as the Bun helper. Only one MyActivity writer per login session.
const INSTANCE: &str = r"Local\MyActivityDiscordStatus-v1";
struct Handle(HANDLE);
impl Handle {
    fn is_set(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
    fn set(&self, value: bool) -> Result<()> {
        let ok = unsafe {
            if value {
                SetEvent(self.0)
            } else {
                ResetEvent(self.0)
            }
        };
        if ok == 0 {
            bail!("Windows could not update the MyActivity helper controls.");
        }
        Ok(())
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn system_name(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn existing(name: &str, access: u32, mutex: bool) -> Result<Option<Handle>> {
    let name = system_name(name);
    let value = unsafe {
        if mutex {
            OpenMutexW(access, 0, name.as_ptr())
        } else {
            OpenEventW(access, 0, name.as_ptr())
        }
    };
    if !value.is_null() {
        return Ok(Some(Handle(value)));
    }
    let code = unsafe { GetLastError() };
    if code == ERROR_FILE_NOT_FOUND {
        Ok(None)
    } else {
        bail!("Windows could not verify the MyActivity helper controls.")
    }
}
impl Handle {
    fn event(name: &str) -> Result<Self> {
        let name = system_name(name);
        let value = unsafe { CreateEventW(null(), 1, 0, name.as_ptr()) };
        let code = unsafe { GetLastError() };
        if value.is_null() {
            bail!("Windows could not initialize the MyActivity helper controls.")
        }
        let out = Self(value);
        if code == ERROR_ALREADY_EXISTS {
            bail!("A MyActivity helper is still closing. Wait a moment and retry.")
        }
        Ok(out)
    }
    fn reserve() -> Result<Self> {
        let name = system_name(INSTANCE);
        let h = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        let code = unsafe { GetLastError() };
        if !h.is_null() && code != ERROR_ALREADY_EXISTS {
            return Ok(Self(h));
        }
        if !h.is_null() {
            drop(Self(h));
        }
        if code == ERROR_ALREADY_EXISTS || code == ERROR_ACCESS_DENIED {
            bail!("Another MyActivity helper is running. Stop it from its own menu, then retry.");
        }
        bail!("Windows could not reserve an exclusive MyActivity session.")
    }
}
pub struct Scope(String);
impl Scope {
    pub fn new(exe: &Path, profile: &Path) -> Self {
        let mut h = Sha256::new();
        for path in [exe, profile] {
            let normalized = path.to_string_lossy().to_lowercase();
            for w in std::ffi::OsStr::new(&normalized).encode_wide() {
                h.update(w.to_le_bytes());
            }
            h.update([0, 0]);
        }
        let hash = format!("{:x}", h.finalize());
        Self(format!(r"Local\MyActivityRustPresence-v1-{}", &hash[..24]))
    }
    fn name(&self, suffix: &str) -> String {
        format!("{}-{suffix}", self.0)
    }
    pub fn issue_file(&self) -> String {
        let hash = &self.0[self.0.len() - 24..];
        format!("worker-status-{hash}.txt")
    }
    pub fn state(&self) -> Result<Running> {
        if let Some(stop) = existing(&self.name("stop"), WAIT_ACCESS, false)? {
            if stop.is_set() {
                return Ok(Running::Stopping);
            }
            let ready = existing(&self.name("ready"), WAIT_ACCESS, false)?;
            return Ok(if ready.is_some_and(|h| h.is_set()) {
                Running::Ready
            } else {
                Running::Waiting
            });
        }
        let result = existing(INSTANCE, WAIT_ACCESS, true);
        // File-not-found is the only result that proves the shared lock is absent.
        Ok(match result {
            Ok(None) => Running::Stopped,
            Ok(Some(_)) | Err(_) => Running::Other,
        })
    }
    pub fn verified_saved(&self) -> Result<bool> {
        if self.state()? != Running::Ready {
            return Ok(false);
        }
        Ok(existing(&self.name("durable"), WAIT_ACCESS, false)?.is_some_and(|h| h.is_set()))
    }
    pub fn stop_owned(&self) -> Result<()> {
        let name = self.name("stop");
        if let Some(handle) = existing(&name, SIGNAL_ACCESS, false)? {
            handle.set(true)?;
        } else if self.state()? == Running::Other {
            bail!("Stop the other MyActivity helper from its own menu. This copy won't stop it.");
        } else {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_secs(16);
        loop {
            if existing(&name, WAIT_ACCESS, false)?.is_none() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(anyhow!(
                    "The helper is still stopping. Give Discord a moment and retry."
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
pub struct Control {
    _exclusive: Handle,
    stop: Handle,
    ready: Handle,
    durable: Handle,
}
impl Control {
    pub fn reserve(scope: &Scope) -> Result<Self> {
        let mutex = Handle::reserve()?;
        let stop = Handle::event(&scope.name("stop"))?;
        let ready = Handle::event(&scope.name("ready"))?;
        let durable = Handle::event(&scope.name("durable"))?;
        Ok(Self {
            _exclusive: mutex,
            stop,
            ready,
            durable,
        })
    }
    pub fn stop(&self) -> bool {
        self.stop.is_set()
    }
    pub fn ready(&self, value: bool) -> Result<()> {
        self.ready.set(value)
    }
    pub fn durable(&self, value: bool) -> Result<()> {
        self.durable.set(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scopes_are_separate_and_case_stable() {
        let a = Scope::new(
            Path::new(r"C:\Isolated\App.exe"),
            Path::new(r"C:\Test\settings.json"),
        );
        let b = Scope::new(
            Path::new(r"c:\isolated\app.exe"),
            Path::new(r"c:\test\SETTINGS.JSON"),
        );
        let c = Scope::new(
            Path::new(r"C:\another\App.exe"),
            Path::new(r"C:\Test\settings.json"),
        );
        assert_eq!(a.0, b.0);
        assert_ne!(a.0, c.0);
    }
}
