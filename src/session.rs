/* This Source Code Form is subject to the Mozilla Public License, v. 2.0. */
// A real, hidden top-level window receives Windows' shutdown broadcasts. The
// window thread owns no SDK object and never starts a connection or vetoes shutdown.
use anyhow::{anyhow, Result};
use std::ptr::{null, null_mut};
use std::sync::{
    atomic::{AtomicU8, Ordering},
    mpsc, Arc, Condvar, Mutex, OnceLock,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        Threading::{GetCurrentThreadId, SetProcessShutdownParameters},
    },
    UI::WindowsAndMessaging::*,
};

const RUNNING: u8 = 0;
const QUERY: u8 = 1;
const ENDING: u8 = 2;
const END_BUDGET: Duration = Duration::from_millis(1500);
const ACK_MARGIN: Duration = Duration::from_millis(40);
const CLOSE_RECEIVER: u32 = WM_APP + 37;

pub struct Gate {
    phase: AtomicU8,
    end: OnceLock<Instant>,
    budget: Duration,
    done: Mutex<bool>,
    wake: Condvar,
}
impl Gate {
    pub(super) fn new(budget: Duration) -> Self {
        Self {
            phase: AtomicU8::new(RUNNING),
            end: OnceLock::new(),
            budget,
            done: Mutex::new(false),
            wake: Condvar::new(),
        }
    }
    pub fn running(&self) -> bool {
        self.phase.load(Ordering::Acquire) == RUNNING
    }
    pub fn ending(&self) -> bool {
        self.phase.load(Ordering::Acquire) == ENDING
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.end
            .get()
            .map(|end| *end - ACK_MARGIN.min(self.budget / 4))
    }
    pub fn acknowledge(&self) {
        *self.done.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake.notify_all();
    }
    fn query(&self) {
        let _ = self
            .phase
            .compare_exchange(RUNNING, QUERY, Ordering::AcqRel, Ordering::Acquire);
    }
    fn cancel_query(&self) {
        let _ = self
            .phase
            .compare_exchange(QUERY, RUNNING, Ordering::AcqRel, Ordering::Acquire);
    }
    pub(super) fn confirm(&self) -> Instant {
        let end = *self.end.get_or_init(|| Instant::now() + self.budget);
        self.phase.store(ENDING, Ordering::Release);
        end
    }
    fn wait_for_worker(&self, end: Instant) {
        let done = self.done.lock().unwrap_or_else(|e| e.into_inner());
        let _result = self.wake.wait_timeout_while(
            done,
            end.saturating_duration_since(Instant::now()),
            |done| !*done,
        );
    }
    pub fn wait_to_start(&self, stop: &dyn Fn() -> bool) -> bool {
        while !stop() && !self.ending() {
            if self.running() {
                return true;
            }
            thread::sleep(Duration::from_millis(35));
        }
        false
    }
}

unsafe extern "system" fn receive(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        let create = &*(l as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
    }
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Gate;
    if let Some(gate) = raw.as_ref() {
        match message {
            WM_QUERYENDSESSION => {
                gate.query();
                return 1;
            }
            WM_ENDSESSION => {
                if w == 0 {
                    gate.cancel_query();
                } else {
                    let end = gate.confirm();
                    gate.wait_for_worker(end);
                }
                return 0;
            }
            CLOSE_RECEIVER => {
                DestroyWindow(hwnd);
                return 0;
            }
            // Only our owner or Windows end-session should retire this hidden listener.
            WM_CLOSE => return 0,
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, message, w, l)
}

pub struct Window {
    pub gate: Arc<Gate>,
    hwnd: usize,
    thread: Option<JoinHandle<()>>,
}
impl Window {
    pub fn open() -> Result<Self> {
        let window = Self::with_budget(END_BUDGET)?;
        // Ask Windows to notify this worker ahead of default-priority applications,
        // improving the chance that Discord is still connected (never a guarantee).
        unsafe {
            SetProcessShutdownParameters(0x301, 0);
        }
        Ok(window)
    }
    #[cfg(test)]
    pub(crate) fn simulated_shutdown(&self) -> impl FnOnce() + Send + 'static {
        let own = self.hwnd;
        move || unsafe {
            for (msg, w, expected) in [(WM_QUERYENDSESSION, 0, 1), (WM_ENDSESSION, 1, 0)] {
                let mut reply = 0;
                assert_ne!(
                    SendMessageTimeoutW(own as HWND, msg, w, 0, SMTO_ABORTIFHUNG, 3000, &mut reply),
                    0
                );
                assert_eq!(reply, expected);
            }
        }
    }
    fn with_budget(budget: Duration) -> Result<Self> {
        let gate = Arc::new(Gate::new(budget));
        let shared = Arc::clone(&gate);
        let (ready, receiver) = mpsc::sync_channel(1);
        let thread =
            thread::Builder::new()
                .name("session-window".into())
                .spawn(move || unsafe {
                    let code = GetModuleHandleW(null());
                    let name: Vec<_> = format!(
                        "MyActivity.Session.{}.{}",
                        std::process::id(),
                        GetCurrentThreadId()
                    )
                    .encode_utf16()
                    .chain([0])
                    .collect();
                    let class = WNDCLASSW {
                        lpfnWndProc: Some(receive),
                        hInstance: code,
                        lpszClassName: name.as_ptr(),
                        ..std::mem::zeroed()
                    };
                    if RegisterClassW(&class) == 0 {
                        return;
                    }
                    // NULL parent and no WS_VISIBLE: not a message-only HWND, not a GUI shown to the user.
                    let hwnd = CreateWindowExW(
                        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                        name.as_ptr(),
                        null(),
                        WS_POPUP,
                        0,
                        0,
                        0,
                        0,
                        null_mut(),
                        null_mut(),
                        code,
                        Arc::as_ptr(&shared).cast(),
                    );
                    if !hwnd.is_null() {
                        if ready.send(hwnd as usize).is_ok() {
                            let mut msg: MSG = std::mem::zeroed();
                            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                                DispatchMessageW(&msg);
                            }
                        }
                        if IsWindow(hwnd) != 0 {
                            DestroyWindow(hwnd);
                        }
                    }
                    UnregisterClassW(name.as_ptr(), code);
                    // The Arc outlives every invocation of the window procedure.
                    drop(shared);
                })?;
        let hwnd = receiver
            .recv()
            .map_err(|_| anyhow!("Windows could not start the shutdown listener."))?;
        Ok(Self {
            gate,
            hwnd,
            thread: Some(thread),
        })
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        self.gate.acknowledge();
        if unsafe { PostMessageW(self.hwnd as HWND, CLOSE_RECEIVER, 0, 0) } != 0 {
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn send(hwnd: usize, msg: u32, w: WPARAM) -> usize {
        let mut reply = 0;
        // Never broadcast: address only the test process's own hidden window.
        let ok = unsafe {
            SendMessageTimeoutW(hwnd as HWND, msg, w, 0, SMTO_ABORTIFHUNG, 3000, &mut reply)
        };
        assert_ne!(ok, 0);
        reply
    }
    #[test]
    fn query_cancel_then_confirm_waits_for_worker_ack_only() {
        let window = Window::with_budget(Duration::from_millis(900)).unwrap();
        assert_eq!(unsafe { IsWindowVisible(window.hwnd as HWND) }, 0);
        assert!(unsafe { GetParent(window.hwnd as HWND) }.is_null());
        assert_eq!(send(window.hwnd, WM_QUERYENDSESSION, 0), 1);
        assert!(!window.gate.running() && !window.gate.ending());
        assert_eq!(send(window.hwnd, WM_ENDSESSION, 0), 0);
        assert!(window.gate.running());
        assert_eq!(send(window.hwnd, WM_QUERYENDSESSION, 0), 1);
        let hwnd = window.hwnd;
        let (tx, rx) = mpsc::channel();
        let sending = thread::spawn(move || {
            tx.send(send(hwnd, WM_ENDSESSION, 1)).unwrap();
        });
        let until = Instant::now() + Duration::from_secs(2);
        while !window.gate.ending() && Instant::now() < until {
            thread::yield_now();
        }
        assert!(window.gate.ending());
        assert!(rx.try_recv().is_err());
        window.gate.acknowledge();
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), 0);
        sending.join().unwrap();
        assert_eq!(send(window.hwnd, WM_ENDSESSION, 0), 0);
        assert!(window.gate.ending()); // A committed session never reopens.
    }
    #[test]
    fn missing_worker_ack_returns_within_a_fixed_budget() {
        let window = Window::with_budget(Duration::from_millis(110)).unwrap();
        let t = Instant::now();
        assert_eq!(send(window.hwnd, WM_ENDSESSION, 1), 0);
        assert!(t.elapsed() >= Duration::from_millis(80) && t.elapsed() < Duration::from_secs(2));
        assert!(window.gate.deadline().unwrap() <= Instant::now());
    }
}
