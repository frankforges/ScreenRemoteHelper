// Copyright (c) 2026 frankforges
// SPDX-License-Identifier: GPL-3.0-or-later
#![windows_subsystem = "windows"]
mod auto;
mod brightness;
mod capture;
mod engine;
mod hotkeys;
mod modes;
mod pointers;
mod privacy;
mod report;
mod settings;
mod update;
mod vdd;
use std::{io::Write, path::PathBuf, sync::Mutex};
static LOG: Mutex<Option<PathBuf>> = Mutex::new(None);
fn record(event: &str) {
    let mut location = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let mut t = SYSTEMTIME::default();
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(t: *mut SYSTEMTIME);
    }
    unsafe { GetLocalTime(&mut t) };
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} [{}] {}\r\n",
        t.wYear,
        t.wMonth,
        t.wDay,
        t.wHour,
        t.wMinute,
        t.wSecond,
        t.wMilliseconds,
        std::process::id(),
        event
    );
    let paths = [
        location.clone(),
        std::env::current_exe()
            .ok()
            .map(|p| p.with_extension("log")),
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("ScreenRemoteHelper.log")),
        Some(std::env::temp_dir().join("ScreenRemoteHelper.log")),
    ];
    for p in paths.into_iter().flatten() {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&p)
        {
            if f.write_all(line.as_bytes()).is_ok() && f.flush().is_ok() {
                *location = Some(p);
                return;
            }
        }
    }
    *location = None;
}
fn log_path() -> Option<PathBuf> {
    LOG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
use std::{
    mem::size_of,
    ptr::{null, null_mut},
    sync::atomic::{AtomicIsize, AtomicU32, Ordering},
};
use windows_sys::{
    core::w,
    Win32::{
        Devices::Display::*,
        Foundation::*,
        System::{
            LibraryLoader::GetModuleHandleW, RemoteDesktop::ProcessIdToSessionId,
            RemoteDesktop::WTSGetActiveConsoleSessionId, Threading::GetCurrentProcessId,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

const NAME: *const u16 = w!("ScreenRemoteHelper");
const CLASS: *const u16 = w!("ScreenRemoteHelper.Tray.7AD14D");
const TRAY: u32 = WM_APP + 1;
const NOTICE: u32 = WM_APP + 3;
const RETRY_ICON: usize = 1;
static RESTART: AtomicU32 = AtomicU32::new(0);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// Messages the engine asks the tray to show, so it never waits on a dialog.
#[derive(Clone, Copy)]
#[repr(usize)]
enum Notice {
    NoShortcut = 1,
    CurtainOnly,
    Failed,
    NoExternal,
    VirtualInUse,
    AutoNotSaved,
    DriverMissing,
    DriverNeeded,
    ModeAdded,
    ModeNotAdded,
    ParsecRestart,
    ParsecScreen,
    VirtualOn,
    VirtualOff,
    VirtualBack,
    VirtualGone,
    PointersOn,
    PointersOff,
    PointersFailed,
}
fn notify(n: Notice) {
    unsafe { PostMessageW(WINDOW.load(Ordering::SeqCst) as HWND, NOTICE, n as usize, 0) };
}
/// Parsec's own instructions. ScreenRemoteHelper never downloads or installs the driver.
unsafe fn open_driver_page() {
    record("Driver page opened");
    ShellExecuteW(
        null_mut(),
        w!("open"),
        w!("https://support.parsec.app/hc/en-us/articles/4422939339789-Overview-Prerequisites-and-Installation"),
        null(),
        null(),
        SW_SHOWNORMAL,
    );
}
unsafe fn show_notice(h: HWND, code: usize) {
    let driver = if code == Notice::DriverMissing as usize {
        w!("The Parsec Virtual Display Driver is not available on this PC, so the screens are covered in black instead. Your session keeps working, but the screens are still powered on.\n\nInstall the driver to turn them off. Open Parsec's instructions now?")
    } else if code == Notice::DriverNeeded as usize {
        w!("This mode needs the Parsec Virtual Display Driver, which is not available on this PC. Nothing was changed.\n\nOpen Parsec's instructions now?")
    } else {
        null()
    };
    if !driver.is_null() {
        if MessageBoxW(h, driver, NAME, MB_YESNO | MB_ICONINFORMATION) == IDYES {
            open_driver_page();
        }
        return;
    }
    for (notice, text) in [
        (Notice::VirtualOn, "The virtual monitor is on."),
        (Notice::VirtualOff, "The virtual monitor is off."),
        (
            Notice::VirtualBack,
            "Another program turned the virtual monitor off. It is on again.",
        ),
        (
            Notice::VirtualGone,
            "The virtual monitor is off. Another program or Windows settings turned it off twice.",
        ),
        (
            Notice::PointersOn,
            "Two pointers is on. Ctrl+Alt+Shift+F12 turns it off.",
        ),
        (Notice::PointersOff, "Two pointers is off."),
        (
            Notice::PointersFailed,
            "Two pointers stopped or could not start. Use Report a problem to send the log.",
        ),
    ] {
        if code == notice as usize {
            return balloon(h, text);
        }
    }
    if code == Notice::ParsecRestart as usize {
        MessageBoxW(h, w!("The choice was saved, but this Parsec installation applies it only after you restart Parsec. If Parsec is closed, it applies the next time it starts."), NAME, MB_ICONINFORMATION);
        return;
    }
    if code == Notice::ParsecScreen as usize {
        MessageBoxW(h, w!("Could not change the screen that Parsec shows. Check that Parsec is installed and running on this PC."), NAME, MB_ICONWARNING);
        return;
    }
    if code == Notice::ModeAdded as usize {
        MessageBoxW(h, w!("The rate was added to the driver. It applies the next time you turn the screens off."), NAME, MB_ICONINFORMATION);
        return;
    }
    let text = match code {
        x if x == Notice::NoShortcut as usize => w!("Ctrl + Alt + Shift + F9 is taken by another program, so the screens were left on. Close that program and restart ScreenRemoteHelper."),
        x if x == Notice::CurtainOnly as usize => w!("The virtual monitor could not be used, so the screens are covered in black instead. They are still powered on.\n\nSee the diagnostic log for details."),
        x if x == Notice::NoExternal as usize => w!("No external monitor is active. Use Screens off instead."),
        x if x == Notice::VirtualInUse as usize => w!("Parsec already added a virtual monitor. Screens off will use that one."),
        x if x == Notice::AutoNotSaved as usize => w!("Could not save the Parsec setting. The previous setting remains active."),
        x if x == Notice::ModeNotAdded as usize => w!("The rate was not added, so the previous one stays. Either permission was declined or the driver's five custom slots are full."),
        _ => w!("Could not start the requested display mode. Check Windows display settings and the diagnostic log before continuing."),
    };
    MessageBoxW(h, text, NAME, MB_ICONWARNING);
}
unsafe fn confirm(h: HWND, text: *const u16) -> bool {
    MessageBoxW(h, text, NAME, MB_OKCANCEL | MB_ICONWARNING) == IDOK
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
unsafe fn local() -> bool {
    let mut id = 0;
    ProcessIdToSessionId(GetCurrentProcessId(), &mut id) != 0
        && id == WTSGetActiveConsoleSessionId()
}
unsafe fn config(flags: u32) -> i32 {
    SetDisplayConfig(0, null(), 0, null(), flags)
}
unsafe fn tray(h: HWND, cmd: u32) -> bool {
    let mut n = NOTIFYICONDATAW::default();
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = h;
    n.uID = 1;
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = TRAY;
    n.hIcon = LoadIconW(GetModuleHandleW(null()), 1usize as _);
    let tip = wide("ScreenRemoteHelper • Right-click for display controls");
    n.szTip[..tip.len()].copy_from_slice(&tip);
    !n.hIcon.is_null() && Shell_NotifyIconW(cmd, &n) != 0
}
/// A Windows notification. It never takes the keyboard from anyone.
unsafe fn balloon(h: HWND, text: &str) {
    let mut n = NOTIFYICONDATAW::default();
    n.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = h;
    n.uID = 1;
    n.uFlags = NIF_INFO;
    n.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND | NIIF_RESPECT_QUIET_TIME;
    for (to, text) in [
        (&mut n.szInfo[..], text),
        (&mut n.szInfoTitle[..], "ScreenRemoteHelper"),
    ] {
        let text = wide(text);
        to[..text.len()].copy_from_slice(&text);
    }
    Shell_NotifyIconW(NIM_MODIFY, &n);
}
fn opens_menu(event: u32) -> bool {
    event == WM_RBUTTONUP
}
#[test]
fn tray_only_handles_right_release() {
    for event in [
        WM_LBUTTONDOWN,
        WM_LBUTTONUP,
        WM_LBUTTONDBLCLK,
        WM_RBUTTONDOWN,
    ] {
        assert!(!opens_menu(event));
    }
    assert!(opens_menu(WM_RBUTTONUP));
}
fn checked(on: bool) -> u32 {
    if on {
        MF_CHECKED
    } else {
        MF_STRING
    }
}
const SIZE: i32 = 100;
const RATE: i32 = 200;
const SCREEN: i32 = 300;
const MAIN: i32 = 400;
fn sizes() -> impl Iterator<Item = &'static (&'static str, u32, u32)> {
    modes::WIDE.iter().chain(&modes::TALL)
}
unsafe fn size_menu(now: modes::Mode) -> HMENU {
    let m = CreatePopupMenu();
    for (i, (name, w, h)) in sizes().enumerate() {
        if i == 0 {
            AppendMenuW(m, MF_GRAYED, 0, w!("16:9, standard"));
        } else if i == modes::WIDE.len() {
            AppendMenuW(m, MF_SEPARATOR, 0, null());
            AppendMenuW(m, MF_GRAYED, 0, w!("16:10, taller"));
        }
        AppendMenuW(
            m,
            checked((now.w, now.h) == (*w, *h)),
            (SIZE + i as i32) as usize,
            wide(&format!("{name} ({w} \u{d7} {h})")).as_ptr(),
        );
    }
    m
}
unsafe fn rate_menu(now: modes::Mode) -> HMENU {
    let m = CreatePopupMenu();
    for (i, hz) in modes::RATES.into_iter().enumerate() {
        let setup = modes::Mode { hz, ..now }.needs_setup();
        let note = if setup {
            "  (adds it to the driver)"
        } else {
            ""
        };
        AppendMenuW(
            m,
            checked(now.hz == hz),
            (RATE + i as i32) as usize,
            wide(&format!("{hz} Hz{note}")).as_ptr(),
        );
    }
    if let Some(fps) = auto::stream_limit() {
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        AppendMenuW(
            m,
            MF_GRAYED,
            0,
            wide(&format!("Parsec streams up to {fps} FPS")).as_ptr(),
        );
    }
    m
}
/// Moves the taskbar and the main screen, so it never happens as a side effect.
unsafe fn main_screen_menu(v: &engine::View, screens: &[privacy::Screen]) -> HMENU {
    let list = CreatePopupMenu();
    if engine::busy() || v.active {
        AppendMenuW(list, MF_GRAYED, 0, w!("Restore screens first"));
    } else {
        for (i, s) in screens.iter().enumerate() {
            AppendMenuW(
                list,
                checked(s.main),
                (MAIN + i as i32) as usize,
                wide(&s.name.replace('&', "&&")).as_ptr(),
            );
        }
    }
    list
}
unsafe fn parsec_menu(
    v: &engine::View,
    screens: &[privacy::Screen],
    now: Option<privacy::Key>,
) -> HMENU {
    let m = CreatePopupMenu();
    let list = CreatePopupMenu();
    if engine::busy() || v.active {
        AppendMenuW(
            list,
            MF_GRAYED,
            0,
            w!("Virtual monitor while the screens are off"),
        );
    } else {
        let names = std::iter::once("Automatic (Windows main screen)".to_string())
            // An ampersand would become a shortcut underline.
            .chain(screens.iter().map(|s| s.name.replace('&', "&&")));
        for (i, name) in names.enumerate() {
            let on = i.checked_sub(1).map(|n| screens[n].key) == now;
            AppendMenuW(
                list,
                checked(on),
                (SCREEN + i as i32) as usize,
                wide(&name).as_ptr(),
            );
        }
    }
    AppendMenuW(m, MF_POPUP, list as usize, w!("Screen shown in Parsec"));
    let pointers = pointers::running();
    let (state, text) = if pointers {
        (MF_CHECKED, w!("Two pointers\tCtrl+Alt+Shift+F12"))
    } else if v.active || engine::busy() {
        (MF_GRAYED, w!("Two pointers (restore screens first)"))
    } else if screens.len() < 2 {
        (MF_GRAYED, w!("Two pointers (needs a second screen)"))
    } else {
        (MF_STRING, w!("Two pointers"))
    };
    AppendMenuW(m, state, 26, text);
    AppendMenuW(
        m,
        checked(v.auto_enabled),
        13,
        w!("Auto on Parsec connection (screens off)"),
    );
    AppendMenuW(
        m,
        checked(v.auto_end),
        25,
        w!("Auto on Parsec disconnection (restore, virtual monitor off)"),
    );
    AppendMenuW(m, MF_GRAYED, 0, wide(v.auto_status).as_ptr());
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    match vdd::version() {
        Some(n) => AppendMenuW(
            m,
            MF_GRAYED,
            0,
            wide(&format!("Virtual display driver 0.{n} installed")).as_ptr(),
        ),
        None => AppendMenuW(m, MF_STRING, 17, w!("Get the virtual display driver...")),
    };
    m
}
unsafe fn choose_mode(h: HWND, m: modes::Mode) {
    if m.needs_setup() {
        let text = wide(&format!(
            "The Parsec driver does not include {} \u{d7} {} at {} Hz. ScreenRemoteHelper can add it as a custom mode. Windows will ask for administrator permission.\n\nAdd it?",
            m.w, m.h, m.hz
        ));
        if confirm(h, text.as_ptr()) {
            modes::request_setup(m);
        }
    } else if modes::save(m) {
        record(&format!("Virtual monitor set to {}", m.text()));
        engine::post(engine::Cmd::ApplyMode);
    } else {
        MessageBoxW(h, w!("Could not save the resolution."), NAME, MB_ICONERROR);
    }
}
unsafe fn menu(h: HWND) {
    let v = engine::view();
    let startup = settings::starts_with_windows();
    let dimming = settings::dimming();
    let m = CreatePopupMenu();
    if engine::busy() {
        AppendMenuW(m, MF_GRAYED, 0, w!("Changing displays..."));
        AppendMenuW(m, MF_STRING, 9, w!("Restore screens\tCtrl+Alt+Shift+F9"));
    } else if v.active {
        AppendMenuW(m, MF_GRAYED, 0, wide(v.mode).as_ptr());
        if !v.confirmed {
            AppendMenuW(
                m,
                MF_STRING,
                8,
                w!("Keep virtual display\tCtrl+Alt+Shift+F10"),
            );
        }
        AppendMenuW(m, MF_STRING, 9, w!("Restore screens\tCtrl+Alt+Shift+F9"));
    } else {
        AppendMenuW(m, MF_STRING, 14, w!("Screens off\tCtrl+Alt+Shift+F8"));
    }
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    let (screens, shown) = capture::choices();
    AppendMenuW(
        m,
        MF_POPUP,
        parsec_menu(&v, &screens, shown) as usize,
        w!("Parsec"),
    );
    AppendMenuW(m, checked(startup), 15, w!("Start with Windows"));
    let sub = CreatePopupMenu();
    let mode = modes::preference();
    // From the desktop itself, so it is right even if another program changed it.
    let shown_virtual = screens.iter().find(|s| s.path == "virtual");
    let virtual_text = match shown_virtual {
        _ if v.active => "Keep virtual monitor after restoring".into(),
        _ if engine::busy() => "Virtual monitor: changing...".into(),
        Some(s) => s.name.replacen("Virtual monitor", "Virtual monitor: on", 1),
        None => "Virtual monitor: off".to_string(),
    };
    AppendMenuW(
        sub,
        if engine::busy() {
            MF_GRAYED
        } else {
            checked(if v.active {
                v.virtual_on
            } else {
                shown_virtual.is_some()
            })
        },
        18,
        wide(&virtual_text).as_ptr(),
    );
    AppendMenuW(
        sub,
        MF_POPUP,
        size_menu(mode) as usize,
        w!("Virtual monitor resolution"),
    );
    AppendMenuW(
        sub,
        MF_POPUP,
        rate_menu(mode) as usize,
        w!("Virtual monitor refresh rate"),
    );
    AppendMenuW(
        sub,
        MF_POPUP,
        main_screen_menu(&v, &screens) as usize,
        w!("Windows main screen"),
    );
    AppendMenuW(sub, MF_SEPARATOR, 0, null());
    let modes = if v.active || engine::busy() {
        MF_GRAYED
    } else {
        MF_STRING
    };
    AppendMenuW(sub, modes, 6, w!("Black curtain"));
    AppendMenuW(sub, modes, 12, w!("Black external screens..."));
    AppendMenuW(sub, modes, 7, w!("Virtual only..."));
    AppendMenuW(sub, modes, 10, w!("Virtual only, 60-second test..."));
    AppendMenuW(sub, MF_SEPARATOR, 0, null());
    AppendMenuW(sub, checked(dimming), 16, w!("Dim black external monitors"));
    AppendMenuW(m, MF_POPUP, sub as usize, w!("Advanced"));
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    AppendMenuW(
        m,
        MF_POPUP,
        update::menu() as usize,
        wide(&update::title()).as_ptr(),
    );
    AppendMenuW(m, MF_STRING, 19, w!("Report a problem..."));
    AppendMenuW(m, MF_STRING, 11, w!("Open diagnostic log"));
    AppendMenuW(m, MF_STRING, 5, w!("Exit and restore"));
    let mut p = POINT::default();
    GetCursorPos(&mut p);
    SetForegroundWindow(h);
    let a = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, null());
    PostMessageW(h, WM_NULL, 0, 0);
    DestroyMenu(m);
    use engine::{post, Cmd};
    match a {
        14 => post(Cmd::ScreensOff),
        9 => post(Cmd::Restore),
        8 => post(Cmd::Keep),
        6 => post(Cmd::Curtain),
        12 if confirm(h, w!("Disable built-in panels and keep external monitors on with a black picture?\n\nUse the primary virtual monitor in Parsec. Keep the laptop plugged in. The pointer stays on the virtual desktop. Secure prompts can still appear locally.")) => post(Cmd::Black),
        7 if confirm(h, w!("Turn off every physical screen and use only the virtual monitor?\n\nWith some docks this makes Parsec reset repeatedly. Restore with Ctrl + Alt + Shift + F9.")) => post(Cmd::Virtual),
        10 if confirm(h, w!("Test virtual only for 60 seconds? Choose Keep in the tray or press Ctrl + Alt + Shift + F10 to keep it active. Otherwise the physical screens return.")) => post(Cmd::VirtualTest),
        13 if !v.auto_owned || confirm(h, w!("Turn off automatic control and restore the physical desktop now?")) => post(Cmd::ToggleAuto),
        15 => {
            let ok = settings::start_with_windows(!startup);
            record(&format!("Start with Windows={} saved={ok}", !startup));
            if !ok {
                MessageBoxW(h, w!("Could not change the startup setting."), NAME, MB_ICONERROR);
            }
        }
        16 => {
            let ok = settings::save(&settings::path(settings::DIM), !dimming).is_ok();
            record(&format!("Dim external monitors={} saved={ok}", !dimming));
            if !ok {
                MessageBoxW(h, w!("Could not save the dimming setting."), NAME, MB_ICONERROR);
            } else if dimming {
                brightness::restore();
            }
        }
        11 => {
            record("Log requested");
            if let Some(p) = log_path() {
                let _ = std::process::Command::new("notepad.exe").arg(p).spawn();
            } else {
                MessageBoxW(
                    h,
                    w!("Cannot write the diagnostic log."),
                    NAME,
                    MB_ICONERROR,
                );
            }
        }
        19 => report::open(),
        17 => open_driver_page(),
        18 => post(Cmd::ToggleVirtual),
        25 => post(Cmd::ToggleAutoEnd),
        26 => post(Cmd::TogglePointers),
        5 => {
            DestroyWindow(h);
        }
        21..=24 => update::command(h, a),
        a if a >= MAIN => {
            if let Some(s) = screens.get((a - MAIN) as usize) {
                if !s.main {
                    engine::make_main(s.key);
                }
            }
        }
        a if a >= SCREEN => {
            let key = match a - SCREEN {
                0 => None,
                n => screens.get(n as usize - 1).map(|s| s.key),
            };
            if key != shown {
                engine::show_on(key);
            }
        }
        a if a >= RATE => {
            if let Some(hz) = modes::RATES.get((a - RATE) as usize) {
                choose_mode(h, modes::Mode { hz: *hz, ..mode });
            }
        }
        a if a >= SIZE => {
            if let Some((_, w, height)) = sizes().nth((a - SIZE) as usize) {
                let mut next = modes::Mode {
                    w: *w,
                    h: *height,
                    ..mode
                };
                // Picking a size should never need permission. 60 Hz always works.
                if next.needs_setup() {
                    next.hz = 60;
                }
                choose_mode(h, next);
            }
        }
        _ => (),
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match msg {
        TRAY if windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(h) != 0 => {
            if opens_menu(b as u32) {
                menu(h);
            }
        }
        NOTICE => show_notice(h, a),
        update::MESSAGE => update::finished(h),
        WM_TIMER if a == update::TIMER => update::tick(),
        WM_TIMER if a == RETRY_ICON => {
            if tray(h, NIM_ADD) {
                KillTimer(h, RETRY_ICON);
                record("Tray ready after retry");
            }
        }
        WM_DESTROY => {
            tray(h, NIM_DELETE);
            PostQuitMessage(0);
        }
        _ if msg != 0 && msg == RESTART.load(Ordering::Relaxed) => {
            if tray(h, NIM_ADD) {
                KillTimer(h, RETRY_ICON);
            }
        }
        _ => return DefWindowProcW(h, msg, a, b),
    }
    0
}
fn main() {
    unsafe {
        use windows_sys::Win32::UI::HiDpi::*;
        let arg = |n| std::env::args().nth(n);
        // An update asks the new file whether it runs on this PC. It touches nothing.
        if arg(1).as_deref() == Some("--probe") {
            return;
        }
        if arg(1).as_deref() == Some("--after") {
            if let Some(pid) = arg(2).and_then(|p| p.parse().ok()) {
                update::wait_for(pid);
            }
        }
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if arg(1).as_deref() != Some(pointers::ARG) {
            record(concat!(
                "ScreenRemoteHelper ",
                env!("CARGO_PKG_VERSION"),
                " startup"
            ));
        }
        std::panic::set_hook(Box::new(|info| record(&format!("Panic: {info}"))));
        if arg(1).as_deref() == Some(pointers::ARG) {
            let owner = arg(2).and_then(|p| p.parse().ok());
            std::process::exit(if owner.is_some_and(|p| pointers::run(p)) {
                0
            } else {
                5
            });
        }
        if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--test-driver")) {
            std::process::exit(if local() && privacy::test_driver() {
                0
            } else {
                3
            })
        }
        if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--add-mode")) {
            let ok = std::env::args().nth(2).is_some_and(|m| modes::register(&m));
            std::process::exit(if ok { 0 } else { 4 });
        }
        let check = std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check"));
        if !check && !FindWindowW(CLASS, null()).is_null() {
            if !check {
                MessageBoxW(null_mut(),w!("Already running. Look for the moon and monitor in the system tray or hidden icons."),NAME,MB_OK);
            }
            return;
        }
        let instance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RESTART.store(
            RegisterWindowMessageW(w!("TaskbarCreated")),
            Ordering::Relaxed,
        );
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            NAME,
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        let icon = !h.is_null() && tray(h, NIM_ADD);
        // At sign-in the taskbar may not exist yet. Keep running and retry.
        if h.is_null() || (check && !icon) {
            if !check {
                MessageBoxW(
                    null_mut(),
                    w!("Could not create the tray icon."),
                    NAME,
                    MB_ICONERROR,
                );
            }
            std::process::exit(1);
        }
        if check {
            let ok =
                log_path().is_some() && privacy::check(h) && local() && vdd::version().is_some();
            DestroyWindow(h);
            std::process::exit(if ok { 0 } else { 2 });
        }
        WINDOW.store(h as isize, Ordering::SeqCst);
        brightness::install();
        let Some(engine) = engine::start() else {
            record("Display engine unavailable");
            tray(h, NIM_DELETE);
            std::process::exit(1);
        };
        // After the engine, so a shortcut always has somewhere to go.
        hotkeys::start();
        update::start(h);
        if icon {
            record("Tray ready");
        } else {
            record("Taskbar not ready, retrying the tray icon");
            SetTimer(h, RETRY_ICON, 1000, None);
        }
        if log_path().is_none() {
            MessageBoxW(
                h,
                w!("Unable to write the diagnostic log. Run from a writable folder."),
                NAME,
                MB_ICONWARNING,
            );
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        engine::post(engine::Cmd::Quit);
        let _ = engine.join();
        record("Tray closed");
        update::relaunch();
    }
}
