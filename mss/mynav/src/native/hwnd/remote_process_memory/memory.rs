// Adapted from Xalia Win32, Copyright (c) 2022 Esme Povirk. MIT, see ../../../LICENSE-Xalia.
use super::*;
use std::ffi::c_void;
use windows::{
    Win32::{
        Foundation::*,
        System::{Diagnostics::Debug::*, Memory::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::BOOL,
};

const SIZE: usize = 8192;
fn fits(address: usize, wide: bool) -> bool {
    address != 0
        && (wide
            || address
                .checked_add(SIZE - 1)
                .is_some_and(|end| u32::try_from(end).is_ok()))
}
#[test]
fn whole_allocation_must_fit_the_receiver() {
    assert!(fits(u32::MAX as usize - SIZE + 1, false));
    assert!(!fits(u32::MAX as usize - SIZE + 2, false));
    assert!(!fits(1usize << 32, false));
    assert!(fits(1usize << 32, true));
}
// A timed-out control may still use its page. Keep a bounded quarantine
// until its process exits. A retry gets a new page after the cooldown.
use std::time::{Duration, Instant};
const COOLDOWN: Duration = Duration::from_secs(5);
struct Failure {
    pid: u32,
    hwnd: HWND,
    at: Instant,
    process: HANDLE,
}
impl Drop for Failure {
    fn drop(&mut self) {
        unsafe {
            if !self.process.is_invalid() {
                let _ = CloseHandle(self.process);
            }
        }
    }
}
thread_local! {
    static FAILED: std::cell::RefCell<Vec<Failure>> = const {std::cell::RefCell::new(Vec::new())};
}
fn ready(
    bad: &mut Vec<Failure>,
    pid: u32,
    hwnd: HWND,
    now: Instant,
    alive: impl Fn(HANDLE) -> bool,
) -> bool {
    bad.retain(|entry| alive(entry.process));
    bad.len() < 64
        && !bad.iter().any(|entry| {
            entry.pid == pid && entry.hwnd == hwnd && now.duration_since(entry.at) < COOLDOWN
        })
}
#[test]
fn retry_after_cooldown_and_recover_quota_on_process_exit() {
    let now = Instant::now();
    let h = HWND::default();
    let mut bad = vec![Failure {
        pid: 1,
        hwnd: h,
        at: now,
        process: HANDLE::default(),
    }];
    assert!(!ready(&mut bad, 1, h, now, |_| true));
    assert!(ready(&mut bad, 1, h, now + COOLDOWN, |_| true));
    bad.resize_with(64, || Failure {
        pid: 2,
        hwnd: h,
        at: now,
        process: HANDLE::default(),
    });
    assert!(!ready(&mut bad, 3, h, now, |_| true));
    assert!(ready(&mut bad, 3, h, now, |_| false));
}
/// A single scratch allocation per control visit. Only this block is read or written.
/// Never follow a pointer returned by an external window.
pub(in crate::native::hwnd) struct Remote {
    process: HANDLE,
    hwnd: HWND,
    pid: u32,
    ptr: *mut c_void,
    wide: bool,
}
impl Drop for Remote {
    fn drop(&mut self) {
        unsafe {
            if !self.ptr.is_null() {
                let _ = VirtualFreeEx(self.process, self.ptr, 0, MEM_RELEASE);
            }
            if !self.process.is_invalid() {
                let _ = CloseHandle(self.process);
            }
        }
    }
}
impl Remote {
    pub fn open(hwnd: HWND) -> Option<Self> {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if !FAILED.with_borrow_mut(|bad| {
                ready(bad, pid, hwnd, Instant::now(), |p| {
                    WaitForSingleObject(p, 0) != WAIT_OBJECT_0
                })
            }) {
                return None;
            }
            let process = OpenProcess(
                PROCESS_SYNCHRONIZE
                    | PROCESS_VM_OPERATION
                    | PROCESS_VM_READ
                    | PROCESS_VM_WRITE
                    | PROCESS_QUERY_INFORMATION,
                false,
                pid,
            )
            .ok()?;
            let mut mem = Self {
                process,
                hwnd,
                pid,
                ptr: std::ptr::null_mut(),
                wide: false,
            };
            let mut wow = BOOL::default();
            IsWow64Process(process, &mut wow).ok()?;
            mem.wide = cfg!(target_pointer_width = "64") && !wow.as_bool();
            mem.ptr = VirtualAllocEx(
                process,
                None,
                SIZE,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            fits(mem.ptr as usize, mem.wide).then_some(mem)
        }
    }
    fn exchange(&mut self, msg: u32, w: usize, b: &mut [u8]) -> Option<usize> {
        if self.ptr.is_null() || b.len() > SIZE {
            return None;
        }
        let mut pid = 0;
        let mut result = 0;
        unsafe {
            GetWindowThreadProcessId(self.hwnd, Some(&mut pid));
            if pid != self.pid {
                return None;
            }
            WriteProcessMemory(self.process, self.ptr, b.as_ptr().cast(), b.len(), None).ok()?;
            if SendMessageTimeoutW(
                self.hwnd,
                msg,
                WPARAM(w),
                LPARAM(self.ptr as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                150,
                Some(&mut result),
            )
            .0 == 0
            {
                // The receiver may still be executing after a timeout. Leave its page
                // owned by that process instead of reusing or freeing it under the control.
                FAILED.with_borrow_mut(|bad| {
                    bad.push(Failure {
                        pid: self.pid,
                        hwnd: self.hwnd,
                        at: Instant::now(),
                        process: std::mem::take(&mut self.process),
                    })
                });
                self.ptr = std::ptr::null_mut();
                return None;
            }
            if result == 0 {
                return None;
            }
            ReadProcessMemory(self.process, self.ptr, b.as_mut_ptr().cast(), b.len(), None).ok()?;
            Some(result)
        }
    }
    pub fn bounds(&mut self, msg: u32, index: usize, selector: usize) -> Option<Rect> {
        let mut b = [0; 16];
        pointer(&mut b, 0, selector, self.wide);
        self.exchange(msg, index, &mut b)?;
        Some(rect(&b))
    }
    pub fn read_item(&mut self, kind: Layout, id: usize) -> Option<(String, i32, i32)> {
        use windows::Win32::UI::Controls::*;
        let (msg, w) = match kind {
            List => (LVM_GETITEMW, 0),
            Tree => (TVM_GETITEMW, 0),
            Header => (HDM_GETITEMW, id),
            Tab => (TCM_GETITEMW, id),
        };
        let mut b = item(kind, self.wide, self.ptr as usize, id);
        self.exchange(msg, w, &mut b)?;
        let name = string(&b[b.len() - 512..]);
        let (state, children) = if self.wide { (16, 44) } else { (8, 32) };
        Some((name, get(&b, state), get(&b, children)))
    }
    pub fn select(&mut self, index: usize) -> Option<()> {
        let mut b = vec![0; if self.wide { 88 } else { 60 }];
        put(&mut b, 12, 3);
        put(&mut b, 16, 3);
        self.exchange(
            windows::Win32::UI::Controls::LVM_SETITEMSTATE,
            index,
            &mut b,
        )?;
        Some(())
    }
    pub fn toggle(&mut self, index: usize, state: i32) -> Option<()> {
        self.exchange(
            windows::Win32::UI::Controls::LVM_SETITEMSTATE,
            index,
            &mut toggle(self.wide, state),
        )?;
        Some(())
    }
    pub fn winforms(&mut self, msg: u32, n: usize) -> Option<String> {
        if !(1..=SIZE / 2).contains(&n) {
            return None;
        }
        let mut b = vec![0; n * 2];
        let len = self.exchange(msg, n, &mut b)?;
        Some(string(b.get(..len.checked_sub(1)?.checked_mul(2)?)?))
    }
}
