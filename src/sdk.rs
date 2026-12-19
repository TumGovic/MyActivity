/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use std::ffi::{CStr, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{FreeLibrary, FARPROC, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
struct Module(HMODULE);
impl Module {
    fn local(file: &Path) -> Result<Self, &'static str> {
        Self::open(
            file.as_os_str(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    fn system(name: &str) -> Result<Self, &'static str> {
        Self::open(OsStr::new(name), LOAD_LIBRARY_SEARCH_SYSTEM32)
    }
    fn open(name: &OsStr, flags: u32) -> Result<Self, &'static str> {
        let path: Vec<u16> = name.encode_wide().chain([0]).collect();
        let h = unsafe { LoadLibraryExW(path.as_ptr(), null_mut(), flags) };
        if h.is_null() {
            Err("Could not load an native runtime library.")
        } else {
            Ok(Self(h))
        }
    }
    fn symbol(&self, name: &CStr) -> Result<FARPROC, &'static str> {
        let f = unsafe { GetProcAddress(self.0, name.as_ptr().cast()) };
        if f.is_none() {
            Err("The native runtime has an incompatible ABI.")
        } else {
            Ok(f)
        }
    }
    unsafe fn function<T: Copy>(&self, name: &CStr) -> Result<T, &'static str> {
        assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<FARPROC>());
        Ok(std::mem::transmute_copy(&self.symbol(name)?))
    }
}
impl Drop for Module {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
}

type Nullary = unsafe extern "C" fn() -> i32;
pub struct Native {
    _crypto: Module,
    _bridge: Module,
    _sdk: Module,
    _power: Module,
    _user: Module,
    _kernel: Module,
    pub api: Api,
    off: Nullary,
    idle: Nullary,
    stop: Nullary,
    registered: bool,
}
impl Native {
    pub fn open(bridge_path: &Path, sdk_path: &Path) -> Result<Self, &'static str> {
        unsafe {
            let bridge = Module::local(bridge_path)?;
            let sdk = Module::local(sdk_path)?;
            let crypto = Module::system("crypt32.dll")?;
            let p = Module::system("powrprof.dll")?;
            let u = Module::system("user32.dll")?;
            let k = Module::system("kernel32.dll")?;
            let count: Nullary = bridge.function(c"ma_count")?;
            let name: unsafe extern "C" fn(i32) -> *const i8 = bridge.function(c"ma_name")?;
            let bind: unsafe extern "C" fn(i32, FARPROC) -> i32 = bridge.function(c"ma_bind")?;
            let scopes: Nullary = bridge.function(c"ma_check_scopes")?;
            let n = count();
            if !(1..=100).contains(&n) {
                return Err("The native runtime has an invalid ABI.");
            }
            for i in 0..n {
                let n = name(i);
                if n.is_null() || bind(i, sdk.symbol(CStr::from_ptr(n))?) != 1 {
                    return Err("The native runtime cannot bind the SDK.");
                }
            }
            if scopes() != 1 {
                return Err("The Discord SDK scope smoke did not match.");
            }
            let configure: unsafe extern "C" fn(FARPROC, FARPROC, FARPROC, FARPROC) -> i32 =
                bridge.function(c"ma_configure_runtime")?;
            if configure(
                sdk.symbol(c"Discord_Client_RefreshToken")?,
                crypto.symbol(c"CryptProtectData")?,
                crypto.symbol(c"CryptUnprotectData")?,
                k.symbol(c"LocalFree")?,
            ) != 1
            {
                return Err("The authorization interface is unavailable.");
            }
            let api = Api {
                poll: bridge.function(c"ma_poll")?,
                start: bridge.function(c"ma_start")?,
                resume: bridge.function(c"ma_resume")?,
                user_id: bridge.function(c"ma_user_id")?,
                bind_user: bridge.function(c"ma_bind_user")?,
                save_blob: bridge.function(c"ma_save_blob")?,
                revision: bridge.function(c"ma_revision")?,
                expiry: bridge.function(c"ma_expiry")?,
                refresh: bridge.function(c"ma_refresh")?,
                reset: bridge.function(c"ma_reset")?,
                current: bridge.function(c"ma_current")?,
                observed: bridge.function(c"ma_observed")?,
                epoch: bridge.function(c"ma_connection_epoch")?,
                apply: bridge.function(c"ma_apply")?,
                write_state: bridge.function(c"ma_write_state")?,
                handshake_stage: bridge.function(c"ma_handshake_stage")?,
                failure_kind: bridge.function(c"ma_failure_kind")?,
                retry_after_ms: bridge.function(c"ma_retry_after_ms")?,
                rotated: bridge.function(c"ma_rotated")?,
                stop: bridge.function(c"ma_stop")?,
            };
            let off = bridge.function(c"power_display")?;
            let idle = bridge.function(c"power_idle")?;
            let stop = bridge.function(c"power_stop")?;
            let power_start: unsafe extern "C" fn(FARPROC, FARPROC, FARPROC, FARPROC) -> u32 =
                bridge.function(c"power_start")?;
            let reg = p.symbol(c"PowerSettingRegisterNotification")?;
            let unreg = p.symbol(c"PowerSettingUnregisterNotification")?;
            let input = u.symbol(c"GetLastInputInfo")?;
            let ticks = k.symbol(c"GetTickCount")?;
            let registered = power_start(reg, unreg, input, ticks) == 0;
            Ok(Self {
                _crypto: crypto,
                _bridge: bridge,
                _sdk: sdk,
                _power: p,
                _user: u,
                _kernel: k,
                api,
                off,
                idle,
                stop,
                registered,
            })
        }
    }
    pub fn sample(&self) -> (Option<bool>, Option<u32>) {
        unsafe {
            let display = if self.registered { (self.off)() } else { -1 };
            let idle = (self.idle)();
            (
                (display >= 0).then_some(display == 0),
                u32::try_from(idle).ok(),
            )
        }
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        unsafe {
            (self.api.stop)();
            // Clear queued SDK callbacks after dropping the client before unloading DLLs.
            (self.api.reset)();
        }
        if self.registered && unsafe { (self.stop)() } != 0 {
            // The registration still owns a callback pointer.
            self._power.0 = null_mut();
        }
        // Like the original helper, keep the SDK / bridge code mapped through
        // process exit rather than race a late SDK/Windows callback.
        self._bridge.0 = null_mut();
        self._sdk.0 = null_mut();
        self._crypto.0 = null_mut();
    }
}

pub struct Api {
    pub poll: unsafe extern "C" fn() -> i32,
    pub start: unsafe extern "C" fn(u64, u64) -> i32,
    pub resume: unsafe extern "C" fn(u64, u64, *const u8, u32) -> i32,
    pub user_id: unsafe extern "C" fn() -> u64,
    pub bind_user: unsafe extern "C" fn(u64) -> i32,
    pub save_blob: unsafe extern "C" fn(*mut u8, u32) -> i32,
    pub revision: unsafe extern "C" fn() -> i32,
    pub expiry: unsafe extern "C" fn() -> i32,
    pub refresh: unsafe extern "C" fn() -> i32,
    pub reset: unsafe extern "C" fn() -> i32,
    pub current: unsafe extern "C" fn() -> i32,
    pub observed: unsafe extern "C" fn() -> i32,
    pub epoch: unsafe extern "C" fn() -> u32,
    pub apply: unsafe extern "C" fn(i32, i32) -> i32,
    pub write_state: unsafe extern "C" fn() -> i32,
    pub handshake_stage: unsafe extern "C" fn() -> i32,
    pub failure_kind: unsafe extern "C" fn() -> i32,
    pub retry_after_ms: unsafe extern "C" fn() -> i32,
    pub rotated: unsafe extern "C" fn() -> i32,
    pub stop: unsafe extern "C" fn(),
}
