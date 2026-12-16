/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
use crate::signal::MARKER;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

pub enum Notice {
    None,
    Changed,
    Rescan,
    Disconnected,
}
pub struct Watcher {
    directory: HANDLE,
    event: HANDLE,
    // Both allocations stay at fixed addresses until the outstanding I/O has drained.
    request: Box<OVERLAPPED>,
    buffer: Box<[u32; 4096]>,
    queued: bool,
}
pub fn safe_input(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}
impl Watcher {
    pub fn open(path: &Path) -> Option<Self> {
        if !safe_input(path) {
            return None;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        unsafe {
            let directory = CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            if directory == INVALID_HANDLE_VALUE {
                return None;
            }
            let event = CreateEventW(null(), 1, 0, null());
            if event.is_null() {
                CloseHandle(directory);
                return None;
            }
            let mut s = Self {
                directory,
                event,
                request: Box::new(zeroed()),
                buffer: Box::new([0; 4096]),
                queued: false,
            };
            s.arm().then_some(s)
        }
    }
    unsafe fn arm(&mut self) -> bool {
        ResetEvent(self.event);
        *self.request = zeroed();
        self.request.hEvent = self.event;
        self.queued = ReadDirectoryChangesW(
            self.directory,
            self.buffer.as_mut_ptr().cast(),
            size_of::<[u32; 4096]>() as u32,
            0,
            FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE,
            null_mut(),
            &mut *self.request,
            None,
        ) != 0;
        self.queued
    }
    pub fn wait(&mut self, millis: u32) -> Notice {
        if !self.queued {
            return Notice::Disconnected;
        }
        if unsafe { WaitForSingleObject(self.event, millis) } != WAIT_OBJECT_0 {
            return Notice::None;
        }
        let mut size = 0;
        let ok = unsafe { GetOverlappedResult(self.directory, &*self.request, &mut size, 0) != 0 };
        self.queued = false;
        let relevant = if !ok || size == 0 || size as usize > size_of::<[u32; 4096]>() {
            None
        } else {
            let data = unsafe {
                std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), size as usize)
            };
            contains_marker(data)
        };
        if !unsafe { self.arm() } {
            return Notice::Disconnected;
        }
        match relevant {
            None => Notice::Rescan,
            Some(true) => Notice::Changed,
            Some(false) => Notice::None,
        }
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe {
            if self.queued {
                CancelIoEx(self.directory, &*self.request);
                let mut size = 0;
                GetOverlappedResult(self.directory, &*self.request, &mut size, 1);
            }
            CloseHandle(self.directory);
            CloseHandle(self.event);
        }
    }
}
fn contains_marker(buf: &[u8]) -> Option<bool> {
    let mut at = 0;
    loop {
        let header = buf.get(at..at + 12)?;
        let next = u32::from_ne_bytes(header[..4].try_into().ok()?) as usize;
        let len = u32::from_ne_bytes(header[8..12].try_into().ok()?) as usize;
        let data = buf.get(at + 12..at.checked_add(12)?.checked_add(len)?)?;
        if !len.is_multiple_of(2) || (next != 0 && (next < 12 + len || !next.is_multiple_of(4))) {
            return None;
        }
        if len == MARKER.len() * 2
            && data
                .chunks_exact(2)
                .zip(MARKER.bytes())
                .all(|(a, b)| a[1] == 0 && a[0].eq_ignore_ascii_case(&b))
        {
            return Some(true);
        }
        if next == 0 {
            return Some(false);
        }
        at = at.checked_add(next)?;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn record(name: &str, action: u32) -> Vec<u8> {
        let utf: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut r = Vec::new();
        r.extend(0u32.to_le_bytes());
        r.extend(action.to_le_bytes());
        r.extend((utf.len() as u32).to_le_bytes());
        r.extend(utf);
        r
    }
    #[test]
    fn atomic_rename_batch_and_overflow() {
        let mut payload = record("stage.tmp", 4);
        while !payload.len().is_multiple_of(4) {
            payload.push(0);
        }
        let len = payload.len() as u32;
        payload[..4].copy_from_slice(&len.to_le_bytes());
        payload.extend(record(MARKER, 5));
        assert_eq!(contains_marker(&payload), Some(true));
        assert_eq!(contains_marker(&record("unrelated.json", 3)), Some(false));
        assert_eq!(contains_marker(&[]), None);
        payload.truncate(payload.len() - 1);
        assert_eq!(contains_marker(&payload), None);
    }
}
