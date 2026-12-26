//! Two people at one PC: the one connected through Parsec and the one sitting there, each
//! with a pointer and a window to type in. Windows has one of both, so this shares them.
//! Software input is the remote person, hardware input is the local one, who comes first.
//! It runs as a second process of this program, so a failure ends only this. Keys are
//! held in memory only while someone waits for their turn. The log gets only totals.
mod arrow;
mod rules;
use super::{auto, capture, engine, local, notify, privacy, record, Notice};
use rules::{modifier, whose, Area, Ev, Keys, Mouse, Out, Press, To, User, P};
use std::{
    cell::RefCell,
    mem::size_of,
    ptr::null,
    ptr::null_mut,
    sync::{mpsc, Mutex},
    time::{Duration, Instant},
};
use windows_sys::{
    w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Input::*, WindowsAndMessaging::*},
    },
};
/// Marks our own events, so the hooks let them through.
const OWN: usize = 0x5352_0001;
const REFRESH: u32 = WM_APP + 1;
/// The Parsec screen changed. See `AREA`.
const SCREEN: u32 = WM_APP + 2;
const FLUSH: u32 = WM_APP + 3;
/// Write the current totals to the log, for a report.
const REPORT: u32 = WM_APP + 4;
const CLASS: *const u16 = w!("ScreenRemoteHelper.Pointers");
/// The first argument of the second process. The next one is who started it.
pub const ARG: &str = "--two-pointers";
/// The screen Parsec shows. Finding it is too slow for the thread that handles input.
static AREA: Mutex<Option<Area>> = Mutex::new(None);
static CHILD: Mutex<Option<std::process::Child>> = Mutex::new(None);
#[derive(Clone, Copy)]
struct Key {
    vk: u16,
    scan: u16,
    flags: u32,
    /// What it writes, with the modifiers of the person who pressed it.
    text: [u16; 2],
    /// An accent key: its letter brings the text.
    accent: bool,
}
#[derive(Default, Debug, Clone, PartialEq)]
struct Totals {
    pointer_changes: u32,
    /// Times the real pointer was off the Parsec screen during Parsec's turn, and put back.
    put_back: u32,
    /// Clicks while the other person was holding a button, [local, remote].
    ignored_clicks: [u32; 2],
    /// Local clicks that ended a remote press, and releases that only Windows saw.
    broken_drags: u32,
    missed_releases: u32,
    /// Releases with the other person's label.
    swapped_releases: u32,
    /// Touchpad reports that came during a remote press.
    touchpad_blocked: u32,
    /// Times Parsec stopped drawing its pointer, and checks (100 a second) where Windows
    /// showed none: [hidden, suppressed by touch or pen].
    parsec_hid_pointer: u32,
    windows_hid_pointer: [u32; 2],
    /// Times a finger on the touchpad brought the pointer back.
    touchpad_takes: u32,
    /// Scroll steps sent straight to a window, and those that had to take the pointer.
    direct_scrolls: u32,
    taking_scrolls: u32,
    /// Times a window opened or came to the front by itself, [local, remote].
    windows_followed: [u32; 2],
    typing_turns: u32,
    direct_keys: u32,
    /// Turns where the first request to change the window was not enough.
    second_tries: u32,
    window_switch_failed: u32,
    keys_lost: u32,
    slowest_switch_ms: u64,
    inject_failed: u32,
    slowest_hook_us: u128,
    /// Kinds of text fields that needed turns. Window classes, never titles or text.
    turn_kinds: Vec<String>,
}
impl Totals {
    /// Only what happened, on one line.
    fn text(&self) -> String {
        let all = format!("{self:?}");
        let all = all.trim_start_matches("Totals { ").trim_end_matches(" }");
        let mut parts: Vec<String> = vec![];
        for part in all.split(", ") {
            // A list was split too, so join its items again.
            if part.contains(": ") || parts.is_empty() {
                parts.push(part.into());
            } else {
                let last = parts.last_mut().unwrap();
                *last = format!("{last}, {part}");
            }
        }
        parts.retain(|p| !p.ends_with(": 0") && !p.ends_with(": [0, 0]") && !p.ends_with(": []"));
        if parts.is_empty() {
            "nothing yet".into()
        } else {
            parts.join(", ")
        }
    }
    fn problems(&self) -> [u32; 3] {
        [
            self.window_switch_failed,
            self.keys_lost,
            self.inject_failed,
        ]
    }
}
/// A copy for the thread that writes the log. The input thread never touches the disk.
static LATEST: Mutex<Option<Totals>> = Mutex::new(None);
struct State {
    mouse: Mouse,
    keys: Keys<Key>,
    windows: [HWND; 2],
    /// The control inside that window that had the keyboard.
    focus: [HWND; 2],
    /// Inactive window that was told it is active.
    primed: [HWND; 2],
    /// An accent key waiting for its letter: key, scan code, keyboard state.
    dead: [Option<(u16, u16, [u8; 256])>; 2],
    /// Whose click is about to change the active window, and when to look.
    clicked: Option<(User, u64)>,
    /// The last click: whose, when and where.
    last_click: Option<(User, u64, P)>,
    /// Who last used a key that can open or change windows, and when.
    launched: Option<(User, u64)>,
    /// A window change in progress: since when, and how many requests.
    switching: Option<(u64, u32)>,
    started: Instant,
    totals: Totals,
    main: HWND,
    drawn: [HWND; 2],
    /// The screen each drawn arrow was made for, and its point that clicks.
    look: [(HMONITOR, P); 2],
    /// Whether Parsec streams the drawn remote pointer.
    streamed: bool,
    dirty: bool,
    /// Events to send once the hook has returned. Sending from inside it can stall for
    /// longer than Windows allows, and then the original event gets through.
    pending: Vec<INPUT>,
    /// When the last button went down.
    pressed: u64,
    /// Since when the real pointer is off the Parsec screen during Parsec's turn.
    astray: Option<u64>,
}
thread_local! {
    static S: RefCell<Option<State>> = const { RefCell::new(None) };
}
fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    S.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}
impl State {
    fn now(&self) -> u64 {
        // Never zero, so "never" and "just now" differ.
        self.started.elapsed().as_millis() as u64 + 100_000
    }
    fn who(&self, injected: bool, tag: usize) -> Option<User> {
        match tag {
            OWN => None,
            _ if injected => Some(User::Remote),
            _ => Some(User::Local),
        }
    }
    /// Remember where this person works: the window in front and its focused control.
    unsafe fn capture(&mut self, u: User) {
        let i = u as usize;
        let mut g = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as _,
            ..Default::default()
        };
        GetGUIThreadInfo(0, &mut g);
        let front = GetForegroundWindow();
        self.release(u, front);
        self.windows[i] = front;
        self.focus[i] = if g.hwndFocus.is_null() {
            front
        } else {
            g.hwndFocus
        };
    }
    /// Notice a window that became active without a click on it, before a key reaches it.
    unsafe fn follow_front(&mut self) {
        let front = GetForegroundWindow();
        let active = self.keys.active;
        let same = |a: HWND, b: HWND| {
            a == b || !b.is_null() && GetAncestor(a, GA_ROOTOWNER) == GetAncestor(b, GA_ROOTOWNER)
        };
        let Some(area) = self.mouse.screen else {
            return;
        };
        if front.is_null() || self.clicked.is_some() || self.switching.is_some() {
            return;
        }
        if same(front, self.windows[active as usize]) {
            return;
        }
        let now = self.now();
        let mut r = RECT::default();
        GetWindowRect(front, &mut r);
        let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        let remote_screen = x >= area.0 && x < area.2 && y >= area.1 && y < area.3;
        let launched = self.launched.filter(|l| now < l.1 + 3000).map(|l| l.0);
        let click = self.last_click.map(|c| (c.0, c.1));
        // Their own other window: it can only be theirs.
        let u = if same(front, self.windows[active.other() as usize]) {
            active.other()
        } else {
            whose(launched, remote_screen, click, now)
        };
        self.capture(u);
        self.keys.active = u;
        self.totals.windows_followed[u as usize] += 1;
    }
    /// Keep the focused control up to date while their window is in front, so it is known
    /// when another window suddenly takes its place.
    unsafe fn track_focus(&mut self) {
        let i = self.keys.active as usize;
        if self.clicked.is_some() || GetForegroundWindow() != self.windows[i] {
            return;
        }
        let mut g = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as _,
            ..Default::default()
        };
        let thread = GetWindowThreadProcessId(self.windows[i], null_mut());
        if GetGUIThreadInfo(thread, &mut g) != 0
            && !g.hwndFocus.is_null()
            && GetAncestor(g.hwndFocus, GA_ROOT) == self.windows[i]
        {
            self.focus[i] = g.hwndFocus;
        }
    }
    /// Whether the click left the other person's window in front, because it opened
    /// nothing yet. The active window is still theirs then.
    unsafe fn click_changed_nothing(&self, u: User) -> bool {
        let front = GetForegroundWindow();
        let Some((_, _, (x, y))) = self.last_click else {
            return false;
        };
        let hit = GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT);
        self.mouse.screen.is_some()
            && !front.is_null()
            && self.keys.active != u
            && front == self.windows[u.other() as usize]
            && GetAncestor(hit, GA_ROOTOWNER) != GetAncestor(front, GA_ROOTOWNER)
    }
    /// End the "you are active" state of a window that is not in front.
    unsafe fn release(&mut self, u: User, front: HWND) {
        let old = std::mem::replace(&mut self.primed[u as usize], null_mut());
        if !old.is_null() && old != front {
            PostMessageW(old, WM_KILLFOCUS, 0, 0);
            PostMessageW(old, WM_ACTIVATE, WA_INACTIVE as _, 0);
        }
    }
    /// Whether their window takes keys while another one is active. Only programs known
    /// to do it, because the others would lose the letters.
    unsafe fn accepts(&self, u: User) -> bool {
        let i = u as usize;
        if self.windows[i].is_null()
            || IsWindow(self.focus[i]) == 0
            || self.windows[i] == self.windows[u.other() as usize]
        {
            return false;
        }
        let mut name = [0u16; 64];
        let n = GetClassNameW(self.focus[i], name.as_mut_ptr(), 64);
        let name = String::from_utf16_lossy(&name[..n as usize]).to_lowercase();
        name == "edit"
            || name == "scintilla"
            || name.starts_with("richedit")
            || name.starts_with("chrome_")
    }
    /// Fills in what the key writes. True when it is a shortcut, which needs a turn.
    unsafe fn translate(&mut self, u: User, key: &mut Key) -> bool {
        if key.text[0] != 0 {
            return false;
        }
        let has = |codes: &[u16]| self.keys.holds(u, codes);
        let shift = has(&[VK_SHIFT, VK_LSHIFT, VK_RSHIFT]);
        let ctrl = has(&[VK_CONTROL, VK_LCONTROL, VK_RCONTROL]);
        let alt = has(&[VK_MENU, VK_LMENU, VK_RMENU]);
        let gr = has(&[VK_RMENU]) && ctrl;
        if has(&[VK_LWIN, VK_RWIN]) || (ctrl || alt) && !gr {
            return true;
        }
        let mut state = [0u8; 256];
        for (on, code) in [(shift, VK_SHIFT), (gr, VK_CONTROL), (gr, VK_MENU)] {
            state[code as usize] = (on as u8) << 7;
        }
        state[VK_CAPITAL as usize] = (GetKeyState(VK_CAPITAL as i32) & 1) as u8;
        let thread = GetWindowThreadProcessId(self.windows[u as usize], null_mut());
        let layout = GetKeyboardLayout(thread);
        let mut out = [0u16; 8];
        let mut read = |vk: u16, scan: u16, state: &[u8; 256], flags| {
            ToUnicodeEx(
                vk as _,
                scan as _,
                state.as_ptr(),
                out.as_mut_ptr(),
                8,
                flags,
                layout,
            )
        };
        // Flag 4 looks without changing the accent state that Windows keeps.
        const LOOK: u32 = 4;
        let mut n = read(key.vk, key.scan, &state, LOOK);
        if n < 0 {
            self.dead[u as usize] = Some((key.vk, key.scan, state));
            key.accent = true;
            return false;
        }
        if n > 0 {
            if let Some((vk, scan, before)) = self.dead[u as usize].take() {
                read(vk, scan, &before, 0);
                n = read(key.vk, key.scan, &state, 0);
            }
        }
        if n > 0 && out[0] >= 0x20 && out[0] != 0x7f {
            for (a, b) in key.text.iter_mut().zip(&out[..n.min(2) as usize]) {
                *a = *b;
            }
            return false;
        }
        let simple = matches!(
            key.vk,
            VK_BACK
                | VK_RETURN
                | VK_TAB
                | VK_ESCAPE
                | VK_DELETE
                | VK_LEFT
                | VK_RIGHT
                | VK_UP
                | VK_DOWN
                | VK_HOME
                | VK_END
                | VK_PRIOR
                | VK_NEXT
        );
        shift || !simple
    }
    /// Give a key to an inactive window. Letters go as text, so nobody's Shift matters.
    unsafe fn deliver(&mut self, u: User, key: &Key, down: bool) {
        let i = u as usize;
        let to = self.focus[i];
        if self.primed[i] != self.windows[i] && GetForegroundWindow() != self.windows[i] {
            let mut name = [0u16; 16];
            let n = GetClassNameW(to, name.as_mut_ptr(), 16);
            if String::from_utf16_lossy(&name[..n as usize]).starts_with("Chrome_") {
                PostMessageW(self.windows[i], WM_ACTIVATE, WA_ACTIVE as _, 0);
                PostMessageW(to, WM_SETFOCUS, 0, 0);
                self.primed[i] = self.windows[i];
            }
        }
        let mut ok = true;
        if key.text[0] != 0 {
            for c in key.text.iter().filter(|c| down && **c != 0) {
                ok &= PostMessageW(to, WM_CHAR, *c as _, 1) != 0;
            }
        } else if !modifier(key.vk) && !key.accent {
            let extended = (key.flags & KEYEVENTF_EXTENDEDKEY != 0) as isize;
            let at = 1 | (key.scan as isize) << 16 | extended << 24;
            // A release without its press is ignored by these programs.
            ok = if down {
                PostMessageW(to, WM_KEYDOWN, key.vk as _, at) != 0
            } else {
                PostMessageW(to, WM_KEYUP, key.vk as _, at | 3 << 30) != 0
            };
        }
        self.totals.direct_keys += down as u32;
        self.totals.inject_failed += !ok as u32;
    }
    /// Scroll the window under this person's drawn pointer, without the real one.
    unsafe fn scroll(&self, u: User, msg: u32, step: u32) -> bool {
        let (x, y) = self.mouse.pos[u as usize];
        let mut to = WindowFromPoint(POINT { x, y });
        let mut name = [0u16; 64];
        let n = GetClassNameW(to, name.as_mut_ptr(), 64);
        let name = String::from_utf16_lossy(&name[..n as usize]);
        // These only listen to the real pointer.
        if ["Windows.UI.", "Microsoft.UI.", "ApplicationFrame"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            return false;
        }
        if name.starts_with("Intermediate D3D") {
            to = GetAncestor(to, GA_ROOT);
        }
        let held = |codes: &[u16], flag: u32| {
            if self.keys.holds(u, codes) {
                flag
            } else {
                0
            }
        };
        let keys = held(&[VK_SHIFT, VK_LSHIFT, VK_RSHIFT], 4)
            | held(&[VK_CONTROL, VK_LCONTROL, VK_RCONTROL], 8);
        let at = (y as u32 & 0xffff) << 16 | x as u32 & 0xffff;
        PostMessageW(to, msg, (step << 16 | keys) as _, at as i32 as _) != 0
    }
    unsafe fn refresh(&mut self) {
        if !self.dirty {
            self.dirty = true;
            PostMessageW(self.main, REFRESH, 0, 0);
        }
    }
}
unsafe fn send(list: &[INPUT]) -> bool {
    SendInput(list.len() as _, list.as_ptr(), size_of::<INPUT>() as _) == list.len() as u32
}
fn mouse_input(flags: u32, data: u32, p: P) -> INPUT {
    let mut e = INPUT {
        r#type: INPUT_MOUSE,
        ..Default::default()
    };
    e.Anonymous.mi = MOUSEINPUT {
        dx: p.0,
        dy: p.1,
        mouseData: data,
        dwFlags: flags,
        dwExtraInfo: OWN,
        ..Default::default()
    };
    e
}
/// The screen chosen for Parsec, or the Windows main one, which Parsec shows otherwise.
unsafe fn parsec_screen() -> Option<Area> {
    let (screens, chosen) = capture::choices();
    let s = screens
        .iter()
        .find(|s| Some(s.key) == chosen)
        .or(screens.iter().find(|s| s.main))?;
    let device = super::wide(&s.device);
    let mut m = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as _,
        ..Default::default()
    };
    if EnumDisplaySettingsW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut m) == 0 {
        return None;
    }
    let at = m.Anonymous1.Anonymous2.dmPosition;
    Some((
        at.x,
        at.y,
        at.x + m.dmPelsWidth as i32,
        at.y + m.dmPelsHeight as i32,
    ))
}
/// Absolute move, with the pixel centre so rounding cannot shift it.
unsafe fn move_input(p: P) -> INPUT {
    let m = |i| GetSystemMetrics(i) as i64;
    let (x, y) = (m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN));
    let (w, h) = (m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN));
    let n = |v: i64, size: i64| ((v * 65536 + 32768) / size) as i32;
    mouse_input(
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
        0,
        (n(p.0 as i64 - x, w), n(p.1 as i64 - y, h)),
    )
}
/// Keep a drawn pointer on a real screen, sliding along the edge.
unsafe fn clamp(from: P, to: P) -> P {
    let on = |p: P| !MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONULL).is_null();
    [to, (to.0, from.1), (from.0, to.1)]
        .into_iter()
        .find(|p| on(*p))
        .unwrap_or(from)
}
unsafe extern "system" fn mouse_hook(code: i32, a: WPARAM, b: LPARAM) -> LRESULT {
    let start = Instant::now();
    if code == HC_ACTION as i32 && on_mouse(a as u32, &*(b as *const MSLLHOOKSTRUCT)) {
        with(|s| {
            s.totals.slowest_hook_us = s.totals.slowest_hook_us.max(start.elapsed().as_micros())
        });
        return 1;
    }
    CallNextHookEx(null_mut(), code, a, b)
}
/// True when Windows must not act on the event.
unsafe fn on_mouse(msg: u32, e: &MSLLHOOKSTRUCT) -> bool {
    let data = e.mouseData >> 16;
    let x = |down: bool| {
        (
            if data == 1 { 8 } else { 16 },
            if down {
                MOUSEEVENTF_XDOWN
            } else {
                MOUSEEVENTF_XUP
            },
        )
    };
    let (ev, flags) = match msg {
        WM_MOUSEMOVE => (Ev::Move, 0),
        WM_LBUTTONDOWN => (Ev::Down(1), MOUSEEVENTF_LEFTDOWN),
        WM_LBUTTONUP => (Ev::Up(1), MOUSEEVENTF_LEFTUP),
        WM_RBUTTONDOWN => (Ev::Down(2), MOUSEEVENTF_RIGHTDOWN),
        WM_RBUTTONUP => (Ev::Up(2), MOUSEEVENTF_RIGHTUP),
        WM_MBUTTONDOWN => (Ev::Down(4), MOUSEEVENTF_MIDDLEDOWN),
        WM_MBUTTONUP => (Ev::Up(4), MOUSEEVENTF_MIDDLEUP),
        WM_XBUTTONDOWN => (Ev::Down(x(true).0), x(true).1),
        WM_XBUTTONUP => (Ev::Up(x(false).0), x(false).1),
        WM_MOUSEWHEEL => (Ev::Wheel, MOUSEEVENTF_WHEEL),
        WM_MOUSEHWHEEL => (Ev::Wheel, MOUSEEVENTF_HWHEEL),
        _ => return false,
    };
    let mut real = POINT::default();
    GetCursorPos(&mut real);
    with(|s| {
        let Some(u) = s.who(e.flags & LLMHF_INJECTED != 0, e.dwExtraInfo) else {
            return false;
        };
        let now = s.now();
        let real = (real.x, real.y);
        let mut pt = (e.pt.x, e.pt.y);
        let waiting = !s.pending.is_empty();
        if waiting && u == User::Local && s.mouse.owner == u {
            // The real pointer has not arrived yet, so count from where it is going.
            let p = s.mouse.pos[u as usize];
            pt = (p.0 + pt.0 - real.0, p.1 + pt.1 - real.1);
        }
        let holding = s.mouse.holds(u.other());
        let mut out = s.mouse.event(u, ev, pt, real, now, |f, t| clamp(f, t));
        if matches!(ev, Ev::Up(_)) && s.mouse.holds(u.other()) != holding {
            s.totals.swapped_releases += 1;
        }
        if matches!(ev, Ev::Down(_)) {
            s.pressed = now;
        }
        if let Out::Break(p, buttons) = out {
            s.totals.broken_drags += 1;
            for (b, flags, data) in [
                (1, MOUSEEVENTF_LEFTUP, 0),
                (2, MOUSEEVENTF_RIGHTUP, 0),
                (4, MOUSEEVENTF_MIDDLEUP, 0),
                (8, MOUSEEVENTF_XUP, 1),
                (16, MOUSEEVENTF_XUP, 2),
            ] {
                if buttons & b != 0 {
                    s.pending.push(mouse_input(flags, data, (0, 0)));
                }
            }
            out = Out::Take(p);
        }
        if out == Out::Direct {
            if s.scroll(u, msg, data) {
                s.totals.direct_scrolls += 1;
                return true;
            }
            out = s.mouse.take(u);
            s.totals.taking_scrolls += 1;
        }
        if matches!(ev, Ev::Down(_)) {
            if out == Out::Drop {
                s.totals.ignored_clicks[u as usize] += 1;
            } else {
                // Remember where the other one was typing before this click changes it.
                if s.keys.active != u && s.clicked.is_none() {
                    s.capture(s.keys.active);
                }
                s.clicked = Some((u, now + 120));
                s.last_click = Some((u, now, s.mouse.pos[u as usize]));
            }
        }
        s.refresh();
        let place = match out {
            Out::Pass if !waiting => return false,
            Out::Drop | Out::Direct | Out::Break(..) => return true,
            Out::Pass => (ev == Ev::Move).then(|| s.mouse.pos[u as usize]),
            Out::Take(p) => {
                s.totals.pointer_changes += 1;
                Some(p)
            }
        };
        if let Some(p) = place {
            s.pending.push(move_input(p));
        }
        if ev != Ev::Move {
            // A wheel step is signed. For the extra buttons this is their number.
            let data = if ev == Ev::Wheel {
                data as u16 as i16 as i32 as u32
            } else if flags & (MOUSEEVENTF_XDOWN | MOUSEEVENTF_XUP) != 0 {
                data
            } else {
                0
            };
            s.pending.push(mouse_input(flags, data, (0, 0)));
        }
        if !waiting {
            PostMessageW(s.main, FLUSH, 0, 0);
        }
        true
    })
    .unwrap_or(false)
}
unsafe extern "system" fn key_hook(code: i32, a: WPARAM, b: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let e = &*(b as *const KBDLLHOOKSTRUCT);
        let held = |k: u16| GetAsyncKeyState(k as i32) < 0;
        let down = e.flags & LLKHF_UP == 0;
        // The app's shortcuts never wait for a turn. Modifiers may have been kept back, so
        // Windows does not know about them.
        let shortcut = match e.vkCode as u16 {
            VK_F8 => Some(Some(engine::Cmd::ScreensOff)),
            VK_F9 => Some(Some(engine::Cmd::Restore)),
            VK_F10 => Some(Some(engine::Cmd::Keep)),
            VK_F12 => Some(None),
            _ => None,
        };
        if let Some(cmd) = shortcut.filter(|_| down && e.dwExtraInfo != OWN) {
            let user = if e.flags & LLKHF_INJECTED != 0 {
                User::Remote
            } else {
                User::Local
            };
            let chord = with(|s| {
                [
                    [VK_CONTROL, VK_LCONTROL, VK_RCONTROL],
                    [VK_MENU, VK_LMENU, VK_RMENU],
                    [VK_SHIFT, VK_LSHIFT, VK_RSHIFT],
                ]
                .iter()
                .all(|k| held(k[0]) || s.keys.holds(user, k))
            });
            if chord == Some(true) {
                match cmd {
                    // Windows sees the whole shortcut and handles it as usual.
                    Some(_) if held(VK_CONTROL) && held(VK_MENU) && held(VK_SHIFT) => {
                        return CallNextHookEx(null_mut(), code, a, b)
                    }
                    Some(cmd) => engine::post_from_outside(cmd),
                    None => {
                        with(|s| PostMessageW(s.main, WM_CLOSE, 0, 0));
                    }
                }
                return 1;
            }
        }
        let hold = with(|s| {
            let Some(user) = s.who(e.flags & LLKHF_INJECTED != 0, e.dwExtraInfo) else {
                return false;
            };
            let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
            if e.flags & LLKHF_EXTENDED != 0 {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            let mut key = Key {
                vk: e.vkCode as u16,
                scan: e.scanCode as u16,
                flags,
                text: [0; 2],
                accent: false,
            };
            let code = key.vk;
            if key.vk == VK_PACKET {
                key.vk = 0;
                key.flags |= KEYEVENTF_UNICODE;
                key.text[0] = key.scan;
            }
            if down {
                s.follow_front();
            }
            let direct = s.accepts(user);
            let opens = [VK_LWIN, VK_RWIN].contains(&code)
                || s.keys.holds(user, &[VK_LWIN, VK_RWIN, VK_MENU, VK_LMENU])
                || code == VK_RETURN && !direct;
            if down && opens {
                s.launched = Some((user, s.now()));
            }
            // Translating has side effects on accents, so only when it is needed.
            let mut shortcut = false;
            let passes = s.keys.active == user && s.clicked.is_none() && s.keys.first().is_none();
            if down && !modifier(code) && !passes {
                shortcut = s.translate(user, &mut key);
            }
            let settled = s.clicked.is_none();
            let press = Press {
                user,
                code,
                down,
                key,
                shortcut,
                direct,
                settled,
            };
            let now = s.now();
            match s.keys.event(press, now) {
                To::Pass => false,
                To::Stop => true,
                To::Direct => {
                    s.deliver(user, &key, down);
                    true
                }
            }
        });
        if hold == Some(true) {
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, a, b)
}
/// Whether keys sent now would reach this window. A window with an open dialog hands
/// over to the dialog. A closed or unknown window means "whatever is in front".
unsafe fn in_front(h: HWND) -> bool {
    let front = GetForegroundWindow();
    h.is_null() || IsWindow(h) == 0 || front == h || front == GetLastActivePopup(h)
}
/// Ask Windows to bring the window to the front. The change can finish a little later.
unsafe fn activate(h: HWND, attempt: u32) {
    if attempt == 0 {
        // Windows lets the process that made the latest input change the active window.
        send(&[mouse_input(0, 0, (0, 0))]);
        SetForegroundWindow(h);
        return;
    }
    let front = GetForegroundWindow();
    if front.is_null() || IsHungAppWindow(front) != 0 || IsHungAppWindow(h) != 0 {
        return;
    }
    let (me, them) = (
        GetCurrentThreadId(),
        GetWindowThreadProcessId(front, null_mut()),
    );
    if AttachThreadInput(me, them, 1) != 0 {
        SetForegroundWindow(h);
        AttachThreadInput(me, them, 0);
    }
}
/// How long to keep trying before the waiting keys are given up.
const SWITCH: u64 = 1000;
enum Step {
    Ask(HWND, u32),
    Send(Vec<Key>),
}
/// Programs can move the pointer without an event. Bring it back to the Parsec person,
/// after a moment, because a move of our own may still be on its way.
unsafe fn guard() {
    let mut real = POINT::default();
    if GetCursorPos(&mut real) == 0 {
        return;
    }
    let down = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON, VK_XBUTTON1, VK_XBUTTON2]
        .iter()
        .any(|k| GetAsyncKeyState(*k as i32) < 0);
    let mut info = CURSORINFO {
        cbSize: size_of::<CURSORINFO>() as _,
        ..Default::default()
    };
    let known = GetCursorInfo(&mut info) != 0;
    let to = with(|s| {
        if known && info.flags & CURSOR_SHOWING == 0 {
            s.totals.windows_hid_pointer[(info.flags & CURSOR_SUPPRESSED != 0) as usize] += 1;
        }
        // A press of our own needs a moment to arrive.
        let settled = s.pending.is_empty() && s.now() > s.pressed + 150;
        if !down && settled && s.mouse.none_down() {
            s.totals.missed_releases += 1;
        }
        if !s.mouse.astray((real.x, real.y)) || !s.pending.is_empty() {
            s.astray = None;
            return None;
        }
        let now = s.now();
        if now - *s.astray.get_or_insert(now) < 40 {
            return None;
        }
        s.astray = None;
        s.totals.put_back += 1;
        Some(s.mouse.pos[User::Remote as usize])
    })
    .flatten();
    if let Some(p) = to {
        send(&[move_input(p)]);
    }
}
unsafe fn tick(h: HWND) {
    guard();
    let step = with(|s| {
        let now = s.now();
        if let Some((u, at)) = s.clicked {
            if now < at {
                return None;
            }
            if !s.click_changed_nothing(u) {
                s.capture(u);
                // Always, because the window in front belongs to them now.
                s.keys.active = u;
            }
            s.clicked = None;
        }
        s.follow_front();
        s.track_focus();
        let code = |k: &Key| (k.vk, k.flags & KEYEVENTF_KEYUP == 0);
        if let Some(u) = s.keys.first().filter(|u| s.accepts(*u)) {
            if let Some((_, keys)) = s.keys.take_direct(now) {
                for k in keys {
                    s.deliver(u, &k, k.flags & KEYEVENTF_KEYUP == 0);
                }
                return None;
            }
        }
        let (u, change) = s.keys.next(now)?;
        if !change {
            return Some(Step::Send(s.keys.take(now, code)));
        }
        let target = s.windows[u as usize];
        if s.switching.is_none() {
            // The previous person may have switched windows with the keyboard.
            if !in_front(target) {
                let front = GetForegroundWindow();
                if !front.is_null() {
                    s.capture(u.other());
                }
            }
            s.totals.typing_turns += 1;
            let mut name = [0u16; 64];
            let n = GetClassNameW(s.focus[u as usize], name.as_mut_ptr(), 64);
            let name = String::from_utf16_lossy(&name[..n as usize]);
            if s.totals.turn_kinds.len() < 8 && !s.totals.turn_kinds.contains(&name) {
                s.totals.turn_kinds.push(name);
            }
        }
        let (since, tries) = s.switching.unwrap_or((now, 0));
        if in_front(target) {
            s.switching = None;
            s.totals.slowest_switch_ms = s.totals.slowest_switch_ms.max(now - since);
            // Really active now, so it needs telling again next time.
            s.primed[u as usize] = null_mut();
            return Some(Step::Send(s.keys.take(now, code)));
        }
        if now - since > SWITCH {
            // Better lost than typed into the other person's window.
            s.switching = None;
            s.totals.window_switch_failed += 1;
            s.totals.keys_lost += s.keys.take(now, code).len() as u32;
            s.keys.active = u.other();
            return None;
        }
        s.switching = Some((since, tries + 1));
        s.totals.second_tries += (tries == 1) as u32;
        Some(Step::Ask(target, tries))
    })
    .flatten();
    // Outside the borrow: changing the window can call back into this thread.
    match step {
        Some(Step::Ask(window, tries)) => {
            activate(window, tries);
            if in_front(window) {
                // Usually immediate, so do not wait for the next timer.
                PostMessageW(h, WM_TIMER, 1, 0);
            }
        }
        Some(Step::Send(keys)) => {
            let list: Vec<INPUT> = keys
                .iter()
                .map(|k| {
                    let mut e = INPUT {
                        r#type: INPUT_KEYBOARD,
                        ..Default::default()
                    };
                    e.Anonymous.ki = KEYBDINPUT {
                        wVk: k.vk,
                        wScan: k.scan,
                        dwFlags: k.flags,
                        dwExtraInfo: OWN,
                        ..Default::default()
                    };
                    e
                })
                .collect();
            if !send(&list) {
                with(|s| s.totals.inject_failed += 1);
            }
        }
        None => (),
    }
}
unsafe fn draw() {
    let Some((owner, pos, drawn, look)) = with(|s| {
        s.dirty = false;
        (s.mouse.owner, s.mouse.pos, s.drawn, s.look)
    }) else {
        return;
    };
    let change = with(|s| {
        let to = s.mouse.stepping;
        let change = std::mem::replace(&mut s.streamed, to) != to;
        s.totals.parsec_hid_pointer += (change && to) as u32;
        change.then_some(to)
    });
    if let Some(Some(visible)) = change {
        arrow::in_stream(drawn[User::Remote as usize], visible);
    }
    let other = owner.other() as usize;
    let (x, y) = pos[other];
    let screen = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    let mut hot = look[other].1;
    if look[other].0 != screen {
        hot = arrow::paint(drawn[other], arrow::side(x, y));
        with(|s| s.look[other] = (screen, hot));
    }
    ShowWindow(drawn[owner as usize], SW_HIDE);
    SetWindowPos(
        drawn[other],
        HWND_TOPMOST,
        x - hot.0,
        y - hot.1,
        0,
        0,
        SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
    );
}
unsafe fn on_touch() {
    with(|s| {
        let now = s.now();
        let out = s.mouse.touch(now);
        s.totals.touchpad_blocked += (out == Out::Drop) as u32;
        if let Out::Take(p) = out {
            s.totals.pointer_changes += 1;
            s.totals.touchpad_takes += 1;
            s.pending.push(move_input(p));
            s.refresh();
            PostMessageW(s.main, FLUSH, 0, 0);
        }
    });
}
unsafe extern "system" fn proc(h: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match m {
        REFRESH => draw(),
        SCREEN => {
            let area = *AREA.lock().unwrap_or_else(|e| e.into_inner());
            with(|s| {
                s.mouse.screen = area;
                s.look = [(null_mut(), (0, 0)); 2];
                s.refresh();
            });
        }
        FLUSH => {
            // Keep the list until it is sent, so events arriving meanwhile wait behind it.
            while let Some(list) = with(|s| s.pending.clone()).filter(|l| !l.is_empty()) {
                let ok = send(&list);
                with(|s| {
                    s.pending.drain(..list.len());
                    s.totals.inject_failed += !ok as u32;
                });
            }
        }
        WM_DISPLAYCHANGE => {
            if let Some(wake) = WAKE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                let _ = wake.send(());
            }
        }
        // The user may have picked another pointer.
        WM_SETTINGCHANGE => {
            with(|s| s.look = [(null_mut(), (0, 0)); 2]);
        }
        WM_TIMER if a == 2 => {
            if let Some(t) = with(|s| s.totals.clone()) {
                *LATEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
            }
        }
        WM_TIMER => tick(h),
        REPORT => {
            if let Some(t) = with(|s| s.totals.text()) {
                record(&format!("Two pointers so far: {t}"));
            }
        }
        WM_INPUT => {
            on_touch();
            return DefWindowProcW(h, m, a, b);
        }
        WM_DESTROY => PostQuitMessage(0),
        _ => return DefWindowProcW(h, m, a, b),
    }
    0
}
static WAKE: Mutex<Option<mpsc::Sender<()>>> = Mutex::new(None);
/// Keeps `AREA` right: at once after a display change, and within two seconds after
/// another screen was picked for Parsec.
fn watch_screen(h: HWND) {
    let h = h as isize;
    let (wake, woken) = mpsc::channel();
    *WAKE.lock().unwrap_or_else(|e| e.into_inner()) = Some(wake);
    let (mut written, mut last) = (Totals::default(), Instant::now());
    std::thread::spawn(move || loop {
        let now = LATEST.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(now) = now.filter(|n| *n != written) {
            let problem = now.problems() != written.problems();
            // Problems soon, the rest every five minutes. It also survives a crash.
            if last.elapsed().as_secs() >= if problem { 30 } else { 300 } {
                let title = if problem { "problem" } else { "so far" };
                record(&format!("Two pointers {title}: {}", now.text()));
                (written, last) = (now, Instant::now());
            }
        }
        match woken.recv_timeout(Duration::from_secs(2)) {
            // Displays change in several steps.
            Ok(()) => std::thread::sleep(Duration::from_millis(300)),
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(_) => return,
        }
        let now = unsafe { parsec_screen() };
        let mut area = AREA.lock().unwrap_or_else(|e| e.into_inner());
        if now.is_some() && *area != now {
            *area = now;
            record(&format!("Two pointers: Parsec screen is now {now:?}"));
            unsafe { PostMessageW(h as HWND, SCREEN, 0, 0) };
        }
    });
}
/// Ends with the process that started this one, also when that one crashed.
unsafe fn follow_owner(h: HWND, pid: u32) -> bool {
    let owner = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) as isize;
    if owner == 0 {
        return false;
    }
    let h = h as isize;
    std::thread::spawn(move || unsafe {
        WaitForSingleObject(owner as HANDLE, INFINITE);
        PostMessageW(h as HWND, WM_CLOSE, 0, 0);
    });
    true
}
/// The second process. Returns when it is told to stop.
pub unsafe fn run(owner: u32) -> bool {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    if !local() || !FindWindowW(CLASS, null()).is_null() {
        record("Two pointers not started: already running or not the local session");
        return false;
    }
    let i = GetModuleHandleW(null());
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: i,
        lpszClassName: CLASS,
        ..Default::default()
    });
    // Hidden, and top-level because message-only windows miss WM_DISPLAYCHANGE.
    let h = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        CLASS,
        super::NAME,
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
    let area = parsec_screen();
    if h.is_null() || area.is_none() || !follow_owner(h, owner) {
        record(&format!("Two pointers not started: Parsec screen {area:?}"));
        return false;
    }
    *AREA.lock().unwrap_or_else(|e| e.into_inner()) = area;
    let mut at = POINT::default();
    GetCursorPos(&mut at);
    let mut mouse = Mouse::new((at.x, at.y));
    mouse.screen = area;
    if let Some(a) = area {
        mouse.pos[User::Remote as usize] = ((a.0 + a.2) / 2, (a.1 + a.3) / 2);
    }
    let state = State {
        mouse,
        keys: Keys::new(),
        windows: [GetForegroundWindow(), null_mut()],
        focus: [null_mut(); 2],
        primed: [null_mut(); 2],
        dead: [None; 2],
        clicked: None,
        last_click: None,
        launched: None,
        switching: None,
        started: Instant::now(),
        totals: Totals::default(),
        main: h,
        drawn: [arrow::window(false), arrow::window(true)],
        look: [(null_mut(), (0, 0)); 2],
        streamed: false,
        dirty: false,
        pending: vec![],
        pressed: 0,
        astray: None,
    };
    S.with(|s| s.replace(Some(state)));
    watch_screen(h);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    let hooks = [
        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), i, 0),
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), i, 0),
    ];
    if hooks.iter().any(|k| k.is_null()) {
        record("Two pointers not started: Windows refused the input hooks");
        return false;
    }
    // Touchpads only (digitizer page). Their contents are never read. Without one, or if
    // this fails, everything else still works.
    let touchpad = RAWINPUTDEVICE {
        usUsagePage: 0x0d,
        usUsage: 5,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: h,
    };
    let touch = RegisterRawInputDevices(&touchpad, 1, size_of::<RAWINPUTDEVICE>() as _) != 0;
    SetTimer(h, 1, 10, None);
    SetTimer(h, 2, 2000, None);
    record(&format!(
        "Two pointers started, Parsec screen {area:?}, touchpad watch={touch}"
    ));
    let mut m = MSG::default();
    while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
        TranslateMessage(&m);
        DispatchMessageW(&m);
    }
    for k in hooks {
        UnhookWindowsHookEx(k);
    }
    with(|s| {
        let front = GetForegroundWindow();
        for u in [User::Local, User::Remote] {
            s.release(u, front);
        }
        record(&format!(
            "Two pointers stopped after {} s: {}, longest wait for a key {} ms, remote moves {:?}",
            s.started.elapsed().as_secs(),
            s.totals.text(),
            s.keys.longest,
            s.mouse.kinds
        ));
    });
    true
}
fn child() -> std::sync::MutexGuard<'static, Option<std::process::Child>> {
    CHILD.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn running() -> bool {
    child()
        .as_mut()
        .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
}
pub fn start() -> bool {
    if running() {
        return true;
    }
    if unsafe { !local() } || privacy::active() {
        return false;
    }
    let started = std::env::current_exe().and_then(|exe| {
        std::process::Command::new(exe)
            .args([ARG, &std::process::id().to_string()])
            .spawn()
    });
    match started {
        Ok(c) => {
            *child() = Some(c);
            // It ends at once when something it needs is missing.
            std::thread::sleep(Duration::from_millis(400));
            running()
        }
        Err(e) => {
            record(&format!("Two pointers did not start: {e}"));
            false
        }
    }
}
/// True if it was running.
pub fn stop() -> bool {
    let Some(mut c) = child().take() else {
        return false;
    };
    if !matches!(c.try_wait(), Ok(None)) {
        return false;
    }
    unsafe { PostMessageW(FindWindowW(CLASS, null()), WM_CLOSE, 0, 0) };
    for _ in 0..100 {
        if !matches!(c.try_wait(), Ok(None)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    record("Two pointers did not answer, ending it");
    let _ = c.kill();
    let _ = c.wait();
    true
}
/// How it ended, if that happened without `stop`: true means by its own shortcut.
fn ended() -> Option<bool> {
    let mut c = child();
    let status = match c.as_mut()?.try_wait() {
        Ok(None) => return None,
        Ok(s) => s,
        Err(_) => None,
    };
    *c = None;
    let by_shortcut = status.is_some_and(|s| s.success());
    if !by_shortcut {
        record(&format!("Two pointers ended unexpectedly: {status:?}"));
    }
    Some(by_shortcut)
}
pub fn toggle() {
    let n = if stop() {
        Notice::PointersOff
    } else if start() {
        Notice::PointersOn
    } else {
        Notice::PointersFailed
    };
    notify(n);
}
/// Before a report is put together.
pub fn write_totals() {
    if running() {
        unsafe {
            SendMessageTimeoutW(
                FindWindowW(CLASS, null()),
                REPORT,
                0,
                0,
                SMTO_ABORTIFHUNG,
                1000,
                null_mut(),
            )
        };
    }
}
thread_local! {
    static GUESTS: RefCell<Option<auto::Guests>> = const { RefCell::new(None) };
}
/// Twice a second: notice that it ended, and turn it off when the last client leaves.
pub fn poll() {
    if let Some(by_shortcut) = ended() {
        notify(if by_shortcut {
            Notice::PointersOff
        } else {
            Notice::PointersFailed
        });
    }
    GUESTS.with(|g| {
        let mut g = g.borrow_mut();
        if !running() {
            *g = None;
        } else if g.get_or_insert_with(auto::Guests::new).left() {
            *g = None;
            record("Two pointers off: the last Parsec client left");
            stop();
            notify(Notice::PointersOff);
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_log_line_has_only_what_happened() {
        let mut t = Totals::default();
        assert_eq!(t.text(), "nothing yet");
        t.typing_turns = 3;
        t.ignored_clicks = [0, 2];
        t.turn_kinds = vec!["A".into(), "B".into()];
        assert_eq!(
            t.text(),
            "ignored_clicks: [0, 2], typing_turns: 3, turn_kinds: [\"A\", \"B\"]"
        );
    }
}
