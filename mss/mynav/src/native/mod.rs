// Adapted from Xalia UiMain, Copyright (c) 2022 Esme Povirk. MIT, see ../../LICENSE-Xalia.

mod accessible2;
mod execute;
mod hwnd;
mod msaa;
mod providers;
mod uia;
use mss_mynav::{
    Event, Rect,
    dom::{Dom, Routine, Value},
    gudl,
    protocol::write_event,
    ui::Ui,
};
use std::{collections::HashMap, io, mem::size_of, sync::Arc, time::Duration};
use windows::Win32::{
    Foundation::*,
    System::Com::*,
    UI::{Accessibility::*, WindowsAndMessaging::*},
};

fn rect(r: RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        width: r.right.saturating_sub(r.left),
        height: r.bottom.saturating_sub(r.top),
    }
}
fn text(hwnd: HWND) -> String {
    let mut buf = [0; 512];
    let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
    String::from_utf16_lossy(&buf[..n as usize])
}
use std::{
    io::{BufRead, Read},
    rc::Rc,
    sync::mpsc,
    thread,
    time::Instant,
};

fn active() -> Option<(HWND, Rect)> {
    unsafe {
        let mut hwnd = GetForegroundWindow();
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // Xalia's win32_gui_active: the foreground thread's active window.
        if hwnd.is_invalid() && GetGUIThreadInfo(0, &mut info).is_ok() {
            hwnd = info.hwndActive;
        }
        if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).ok()?;
        Some((hwnd, rect(r)))
    }
}
// As Xalia: become a Wine system process so Proton's steam.exe and `wineserver -w`
// do not wait for the helper, and exit when Wine says the last user process ended.
fn make_system_process() {
    use windows::{
        Win32::System::{LibraryLoader::*, Threading::*},
        core::{s, w},
    };
    type Set = unsafe extern "system" fn(HANDLE, u32, *mut HANDLE, u32) -> i32;
    unsafe {
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else {
            return;
        };
        let Some(set) = GetProcAddress(ntdll, s!("NtSetInformationProcess")) else {
            return;
        };
        let set: Set = std::mem::transmute(set);
        let mut event = HANDLE::default();
        // 1000: ProcessWineMakeProcessSystem.
        if set(
            GetCurrentProcess(),
            1000,
            &mut event,
            size_of::<HANDLE>() as u32,
        ) == 0
            && !event.is_invalid()
        {
            // A server Proton waits to end (prefix setup) may already be shutting
            // down: leave before user32 starts a desktop explorer that would hold it.
            if WaitForSingleObject(event, 4000) == WAIT_OBJECT_0 {
                std::process::exit(0)
            }
            let raw = event.0 as usize;
            thread::spawn(move || {
                WaitForSingleObject(HANDLE(raw as _), INFINITE);
                std::process::exit(0)
            });
        }
    }
}

/// Wine starts a program run from Unix through `start.exe /exec`, an ordinary
/// process that waits for it (and ends it with itself) and so would keep
/// `wineserver -w` and Proton's steam.exe waiting. Hand over to a copy outside
/// it, with the same std handles, and let start.exe return.
fn under_start_exe() -> bool {
    use windows::Win32::System::{Diagnostics::ToolHelp::*, Threading::*};
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut processes = vec![];
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            let name = &entry.szExeFile;
            let name = &name[..name.iter().position(|c| *c == 0).unwrap_or(0)];
            processes.push((
                entry.th32ProcessID,
                entry.th32ParentProcessID,
                String::from_utf16_lossy(name).to_ascii_lowercase(),
            ));
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        let me = GetCurrentProcessId();
        processes
            .iter()
            .find(|p| p.0 == me)
            .is_some_and(|me| processes.iter().any(|p| p.0 == me.1 && p.2 == "start.exe"))
    }
}
fn hand_over() -> bool {
    use windows::{
        Win32::System::{Console::*, LibraryLoader::GetModuleFileNameW, Threading::*},
        core::{PCWSTR, PWSTR},
    };
    const MARK: &str = "MYNAV_HANDED_OVER";
    if std::env::var_os(MARK).is_some() || !under_start_exe() {
        return false;
    }
    unsafe {
        let mut path = [0u16; 1024];
        let n = GetModuleFileNameW(None, &mut path) as usize;
        if n == 0 || n >= path.len() {
            return false;
        }
        let mut info = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            ..Default::default()
        };
        for (slot, which) in [
            (&mut info.hStdInput, STD_INPUT_HANDLE),
            (&mut info.hStdOutput, STD_OUTPUT_HANDLE),
            (&mut info.hStdError, STD_ERROR_HANDLE),
        ] {
            let Ok(handle) = GetStdHandle(which) else {
                return false;
            };
            if SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT).is_err() {
                return false;
            }
            *slot = handle;
        }
        let mut line: Vec<u16> = format!("\"{}\"", String::from_utf16_lossy(&path[..n]))
            .encode_utf16()
            .chain([0])
            .collect();
        std::env::set_var(MARK, "1");
        let mut process = PROCESS_INFORMATION::default();
        // Leave start.exe's job if it has one; else start plainly.
        for flags in [CREATE_BREAKAWAY_FROM_JOB, PROCESS_CREATION_FLAGS(0)] {
            if CreateProcessW(
                PCWSTR(path.as_ptr()),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                true,
                flags,
                None,
                None,
                &info,
                &mut process,
            )
            .is_ok()
            {
                let _ = CloseHandle(process.hThread);
                let _ = CloseHandle(process.hProcess);
                return true;
            }
        }
        false
    }
}
pub fn run() -> io::Result<()> {
    if hand_over() {
        return Ok(());
    }
    make_system_process();
    // Match Xalia's dpiAware manifest before creating any GUI or COM objects.
    unsafe {
        use windows::{
            Win32::System::LibraryLoader::*,
            core::{s, w},
        };
        if let Ok(user) = GetModuleHandleW(w!("user32.dll"))
            && let Some(set) = GetProcAddress(user, s!("SetProcessDPIAware"))
        {
            let set: unsafe extern "system" fn() -> windows::core::BOOL = std::mem::transmute(set);
            let _ = set();
        }
    }
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(io::Error::other)?;
    let result = serve();
    unsafe { CoUninitialize() };
    result
}
fn serve() -> io::Result<()> {
    use crate::inbox::{Delivery, Inbox, PATIENCE, PATIENCE_UNCHANGED, Unconfirmed};
    let rx = Arc::new(Inbox::default());
    let tx = rx.clone();
    let clock = Instant::now();
    thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            let mut line = String::new();
            if !matches!(
                stdin.by_ref().take(65537).read_line(&mut line),
                Ok(1..=65536)
            ) {
                break;
            }
            tx.push(clock.elapsed(), mss_mynav::protocol::decode(&line));
        }
        tx.close();
    });
    let (output, events) = mpsc::sync_channel(16);
    let (ack, written) = mpsc::channel();
    thread::spawn(move || {
        let mut stdout = io::stdout().lock();
        for event in events {
            if write_event(&mut stdout, event).is_err() || ack.send(()).is_err() {
                return;
            }
        }
    });
    let emit = |event: Event| -> io::Result<()> {
        output
            .try_send(event)
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(())
    };
    emit(Event::Hello {
        helper: "mynav".into(),
        build: env!("CARGO_PKG_VERSION").into(),
    })?;
    let mut poll_at = None;
    let mut settings = msaa::Settings::default();
    let uia: Option<IUIAutomation> =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
    let mut automation_events = uia.as_ref().map(|_| uia::Events::new());
    let rules = gudl::parse(gudl::MAIN).map_err(io::Error::other)?;
    let mut ui = Ui::default();
    let mut dom = Dom::default();
    let mut window = None;
    let mut reported = None;
    let supported_only = std::env::var("XALIA_SUPPORTED_ONLY").ok();
    let mut last = None;
    let mut connection = hwnd::Connection::new()?;
    let mut logged = false;
    // Another window came up, or MyNav acted on this one, and no scan has shown the result yet.
    let mut changed = false;
    let start = Instant::now();
    let mut unconfirmed = Unconfirmed::new(1, clock.elapsed());
    let result = (|| loop {
        if rx.closed() {
            return Ok(());
        }
        loop {
            match written.try_recv() {
                Ok(()) => {
                    unconfirmed.confirmed(clock.elapsed());
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
            }
        }
        if unconfirmed.stuck(clock.elapsed()) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let now = start.elapsed().as_millis() as u64;
        let mut scan = connection.changed(now) || poll_at.is_some_and(|t| now >= t);
        // WinEvent hooks from other processes do not always arrive under Wine:
        // a launcher that opens after the helper would never be scanned.
        scan |= hwnd::foreground_moved(
            unsafe { GetForegroundWindow() }.0 as usize,
            window.map(|w: (HWND, Rect)| w.0.0 as usize),
        );
        let current = if scan { active() } else { window };
        let foreground = current.map(|w| w.0);
        scan |= automation_events
            .as_mut()
            .is_some_and(|e| e.poll(foreground));
        if current != window {
            if foreground != window.map(|w: (HWND, Rect)| w.0) {
                changed = true;
                ui.foreground_changed(&dom);
                connection.reset();
                poll_at = None;
                settings = msaa::Settings::default();
            }
            window = current;
            last = None;
        }
        if current.is_none() && (reported.take().is_some() || last.is_none()) {
            emit(Event::Log {
                line: "No visible foreground window".into(),
            })?;
            unconfirmed.sent(clock.elapsed());
        }
        let mut boxes = vec![];
        if let Some((hwnd, bounds)) = current
            && scan
        {
            let event = Event::Window {
                hwnd: hwnd.0 as u64,
                client: hwnd::client(hwnd)
                    .filter(|c| c.width > 0 && c.height > 0)
                    .map(|c| Rect {
                        x: c.x.saturating_sub(bounds.x),
                        y: c.y.saturating_sub(bounds.y),
                        ..c
                    }),
                title: text(hwnd),
                width: bounds.width,
                height: bounds.height,
            };
            if reported.as_ref() != Some(&event) {
                reported = Some(event.clone());
                emit(event)?;
                unconfirmed.sent(clock.elapsed());
                last = None;
            }
            msaa::resolve_event(foreground);
            if let Some((mut next, snapshot)) = providers::scan(hwnd, uia.as_ref(), &settings) {
                let count = snapshot.handles.len();
                if let Some(v) = &supported_only {
                    next.set(0, "environ.XALIA_SUPPORTED_ONLY", Value::Text(v.clone()))
                }
                connection.attach(&mut next, hwnd, &snapshot, &rules);
                next.attach(Rc::new(execute::Native(hwnd, snapshot.handles)));
                ui.inherit_window(&mut next, &dom, hwnd.0 as usize, |raw| unsafe {
                    IsWindow(Some(HWND(raw as _))).as_bool()
                });
                next.evaluate(&rules, None);
                let settled = !msaa::Settings::prune(&mut next, count);
                dom = next;
                ui.refresh_at(&mut dom, &rules, now, settled);
                poll_at = settings.update(&dom, count).map(|delay| now + delay);
            } else {
                ui.foreground_changed(&dom);
                let mut empty = Dom::default();
                ui.inherit_window(&mut empty, &dom, 0, |raw| unsafe {
                    IsWindow(Some(HWND(raw as _))).as_bool()
                });
                dom = empty;
            }
        }
        // A late answer is only for a press meant for the control that is still outlined: not in
        // another window, nor after an action until a scan has shown what it did.
        let patience = if changed || !ui.has_selection() {
            PATIENCE
        } else {
            PATIENCE_UNCHANGED
        };
        // Timestamp at read, but check age only after potentially slow provider calls. Answer
        // what queued up meanwhile, as the next pass may be as slow, until the launcher may have
        // changed: the rest waits for a look at it.
        let mut acted = false;
        // A repeat counts from the answer, not from before a slow scan.
        let answered = start.elapsed().as_millis() as u64;
        for left in (0..rx.len().max(1)).rev() {
            let mut input = match rx.take(clock.elapsed(), patience) {
                Delivery::Message(Some(event)) => Some(event),
                Delivery::Message(None) => {
                    if !logged {
                        emit(Event::Log {
                            line: "Ignored unsupported protocol message".into(),
                        })?;
                        logged = true;
                        unconfirmed.sent(clock.elapsed());
                    }
                    None
                }
                Delivery::Reset => {
                    ui.reset_inputs(&dom);
                    None
                }
                Delivery::Idle => None,
                Delivery::Closed => return Ok(()),
            };
            boxes.clear();
            if let Some((hwnd, bounds)) = current {
                // A hidden or destroyed launcher can stay foreground for a moment under Wine:
                // clear its outline now so it never lingers on the game that replaces it.
                if unsafe { GetForegroundWindow() == hwnd && IsWindowVisible(hwnd).as_bool() } {
                    ui.select_due(&mut dom, &rules, now);
                    acted = ui.answer(&mut dom, &rules, input.take(), answered, left > 0);
                    boxes = ui.highlights(&dom, bounds);
                } else {
                    hwnd::invalidate();
                    acted = true;
                }
            }
            if let Some(event) = input.take() {
                ui.idle_input(event);
            }
            if acted {
                break;
            }
        }
        changed = acted || changed && !scan;
        if last.as_ref() != Some(&boxes) {
            last = Some(boxes.clone());
            emit(Event::Highlight { boxes })?;
            unconfirmed.sent(clock.elapsed());
        }
        // Input ends the wait at once. With no outline to clear and nothing held or pending, as
        // during play, only a launcher that opens is left to notice.
        let busy = ui.active() || unconfirmed.any() || last.as_ref().is_some_and(|b| !b.is_empty());
        rx.wait(Duration::from_millis(if busy { 8 } else { 50 }));
    })();
    ui.disconnect(&dom);
    result
}
