//! Owns every display change on its own thread, so the tray, its dialogs and the
//! recovery shortcut keep working while Windows rearranges monitors.
use super::*;
use std::sync::{
    atomic::{AtomicBool, AtomicIsize},
    mpsc,
};
const CLASS: *const u16 = w!("ScreenRemoteHelper.Engine");
const COMMAND: u32 = WM_APP + 2;
const RECHECK: u32 = WM_APP + 9;
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
static ABORT: AtomicBool = AtomicBool::new(false);
/// Outer: a choice is waiting. Inner: the screen, or none for the main one.
static CHOICE: Mutex<Option<Option<privacy::Key>>> = Mutex::new(None);
static MAIN: Mutex<Option<privacy::Key>> = Mutex::new(None);
static VIEW: Mutex<View> = Mutex::new(View::new());

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(usize)]
pub enum Cmd {
    ScreensOff = 1,
    Curtain,
    Black,
    Virtual,
    VirtualTest,
    Keep,
    Restore,
    ToggleAuto,
    ApplyMode,
    ShowOn,
    ToggleVirtual,
    MakeMain,
    ToggleAutoEnd,
    TogglePointers,
    Quit,
}
impl Cmd {
    const ALL: [Cmd; 15] = [
        Cmd::ScreensOff,
        Cmd::Curtain,
        Cmd::Black,
        Cmd::Virtual,
        Cmd::VirtualTest,
        Cmd::Keep,
        Cmd::Restore,
        Cmd::ToggleAuto,
        Cmd::ApplyMode,
        Cmd::ShowOn,
        Cmd::ToggleVirtual,
        Cmd::MakeMain,
        Cmd::ToggleAutoEnd,
        Cmd::TogglePointers,
        Cmd::Quit,
    ];
    fn from(v: usize) -> Option<Self> {
        Self::ALL.into_iter().find(|c| *c as usize == v)
    }
}
/// What the tray needs to draw its menu.
#[derive(Clone)]
pub struct View {
    pub active: bool,
    pub confirmed: bool,
    pub virtual_on: bool,
    pub mode: &'static str,
    pub auto_enabled: bool,
    pub auto_end: bool,
    pub auto_owned: bool,
    pub auto_status: &'static str,
}
impl View {
    const fn new() -> Self {
        Self {
            active: false,
            confirmed: false,
            virtual_on: false,
            mode: "",
            auto_enabled: false,
            auto_end: false,
            auto_owned: false,
            auto_status: "",
        }
    }
}
pub fn view() -> View {
    VIEW.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
pub fn busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}
pub fn set_busy(on: bool) {
    BUSY.store(on, Ordering::SeqCst)
}
/// True once a restore was requested. Activation loops give up when they see it.
pub fn aborted() -> bool {
    ABORT.load(Ordering::SeqCst)
}
pub fn post(cmd: Cmd) {
    // Raise the flag first so an activation already running stops early.
    if matches!(cmd, Cmd::Restore | Cmd::Quit) {
        ABORT.store(true, Ordering::SeqCst);
    }
    unsafe {
        PostMessageW(
            WINDOW.load(Ordering::SeqCst) as HWND,
            COMMAND,
            cmd as usize,
            0,
        )
    };
}
/// From the second process, which has none of the state here.
pub fn post_from_outside(cmd: Cmd) {
    unsafe { PostMessageW(FindWindowW(CLASS, null()), COMMAND, cmd as usize, 0) };
}
/// Make Parsec show this screen, or the Windows main one.
pub fn show_on(key: Option<privacy::Key>) {
    *CHOICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
    post(Cmd::ShowOn);
}
/// Move the Windows main screen and its taskbar here.
pub fn make_main(key: privacy::Key) {
    *MAIN.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
    post(Cmd::MakeMain);
}
pub unsafe fn recheck_later(h: HWND) {
    PostMessageW(h, RECHECK, 0, 0);
}
fn publish() {
    let (auto_enabled, auto_end, auto_owned, auto_status) = auto::label();
    *VIEW.lock().unwrap_or_else(|e| e.into_inner()) = View {
        active: privacy::active(),
        confirmed: privacy::confirmed(),
        virtual_on: privacy::virtual_on(),
        mode: privacy::status(),
        auto_enabled,
        auto_end,
        auto_owned,
        auto_status,
    };
}
unsafe fn run(h: HWND, cmd: Cmd) {
    if matches!(cmd, Cmd::Restore | Cmd::Quit) {
        // Cleared before the work, so a later press still queues its own restore.
        ABORT.store(false, Ordering::SeqCst);
    }
    // With the screens off, nobody can use the PC locally.
    if matches!(
        cmd,
        Cmd::ScreensOff | Cmd::Curtain | Cmd::Black | Cmd::Virtual | Cmd::VirtualTest | Cmd::Quit
    ) {
        pointers::stop();
    }
    match cmd {
        Cmd::ScreensOff => privacy::screens_off(h),
        Cmd::Curtain => privacy::curtain(h),
        Cmd::Black => privacy::advanced(h, privacy::Policy::Black, false),
        Cmd::Virtual => privacy::advanced(h, privacy::Policy::Virtual, false),
        Cmd::VirtualTest => privacy::advanced(h, privacy::Policy::Virtual, true),
        Cmd::Keep => privacy::keep(h),
        Cmd::Restore => privacy::stop(h),
        Cmd::ToggleAuto => auto::toggle(h),
        Cmd::ToggleAutoEnd => auto::toggle_end(),
        Cmd::TogglePointers => pointers::toggle(),
        Cmd::ApplyMode => privacy::apply_mode(),
        Cmd::ShowOn => {
            let key = CHOICE.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(key) = key.filter(|_| !privacy::active()) {
                capture::choose(key)
            }
        }
        Cmd::ToggleVirtual => {
            privacy::toggle_virtual();
            if !privacy::active() {
                capture::back();
                capture::recall(true);
            }
        }
        Cmd::MakeMain => {
            let key = MAIN.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(key) = key {
                privacy::make_main(key)
            }
        }
        Cmd::Quit => {
            privacy::finish(h);
            capture::back();
            brightness::flush();
            DestroyWindow(h);
        }
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if a == auto::TIMER => {
            auto::poll(h);
            auto::arrivals();
            pointers::poll();
            privacy::watch_virtual();
        }
        WM_TIMER => privacy::tick(h, a),
        WM_DISPLAYCHANGE => privacy::changed(h),
        RECHECK => privacy::recheck(h),
        COMMAND => {
            if let Some(cmd) = Cmd::from(a) {
                run(h, cmd)
            }
        }
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(h, msg, a, b),
    }
    // Messages also arrive in the middle of a layout change, which is too early.
    if !privacy::active() && !busy() {
        capture::back();
        if msg == WM_DISPLAYCHANGE {
            capture::recall(false);
        }
    }
    publish();
    0
}
pub fn start() -> Option<std::thread::JoinHandle<()>> {
    let (tx, rx) = mpsc::channel();
    let job = std::thread::spawn(move || unsafe {
        use windows_sys::Win32::UI::HiDpi::*;
        // DPI awareness is per thread. Cover sizes are wrong without this.
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let i = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: i,
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
        // A hidden top-level window. Message-only windows miss WM_DISPLAYCHANGE.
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
            i,
            null(),
        );
        if h.is_null() {
            return;
        }
        WINDOW.store(h as isize, Ordering::SeqCst);
        auto::install(h);
        publish();
        let _ = tx.send(());
        capture::recall(true);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    rx.recv().ok().map(|_| job)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_command_survives_the_message_queue() {
        for c in Cmd::ALL {
            assert_eq!(Cmd::from(c as usize), Some(c));
        }
        assert_eq!(Cmd::from(0), None);
        assert_eq!(Cmd::from(99), None);
    }
}
