use super::*;
#[path = "compat.rs"]
mod compat;
#[path = "extra.rs"]
mod extra;
pub use compat::{Key, Policy};
use std::cell::RefCell;
use windows_sys::Win32::Graphics::Gdi::*;
const COVER: *const u16 = w!("ScreenRemoteHelper.Curtain");
static CONFIRMED: AtomicU32 = AtomicU32::new(0);
pub fn confirmed() -> bool {
    CONFIRMED.load(Ordering::Relaxed) != 0
}
static MISSES: AtomicU32 = AtomicU32::new(0);
const TIMEOUT: usize = 41;
const REFRESH: usize = 42;
thread_local! {
 static STATE:RefCell<Option<Active>>=const {RefCell::new(None)};
}
enum Active {
    Curtain(HWND),
    Compat(compat::Session),
}
#[derive(Clone)]
struct Layout {
    paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    modes: Vec<DISPLAYCONFIG_MODE_INFO>,
}
unsafe fn parsec(p: &DISPLAYCONFIG_PATH_INFO) -> bool {
    device(p, "PSCCDD0")
}
unsafe fn device(p: &DISPLAYCONFIG_PATH_INFO, model: &str) -> bool {
    let mut t = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    t.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    t.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as _;
    t.header.adapterId = p.targetInfo.adapterId;
    t.header.id = p.targetInfo.id;
    DisplayConfigGetDeviceInfo(&mut t.header) == 0
        && String::from_utf16_lossy(&t.monitorDevicePath)
            .split('#')
            .nth(1)
            .is_some_and(|id| id.eq_ignore_ascii_case(model))
}
impl Layout {
    unsafe fn read() -> Option<Self> {
        Self::query(QDC_ONLY_ACTIVE_PATHS)
    }
    unsafe fn query(kind: u32) -> Option<Self> {
        let (mut n, mut m) = (0, 0);
        if GetDisplayConfigBufferSizes(kind, &mut n, &mut m) != 0 || n == 0 {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); m as usize];
        let mut topology = 0;
        if QueryDisplayConfig(
            kind,
            &mut n,
            paths.as_mut_ptr(),
            &mut m,
            modes.as_mut_ptr(),
            if kind == QDC_DATABASE_CURRENT {
                &mut topology
            } else {
                null_mut()
            },
        ) != 0
        {
            return None;
        }
        paths.truncate(n as usize);
        modes.truncate(m as usize);
        Some(Self { paths, modes })
    }
    unsafe fn apply(&self, flags: u32) -> bool {
        SetDisplayConfig(
            self.paths.len() as _,
            self.paths.as_ptr(),
            self.modes.len() as _,
            self.modes.as_ptr(),
            SDC_USE_SUPPLIED_DISPLAY_CONFIG | flags,
        ) == 0
    }
    unsafe fn single(mut path: DISPLAYCONFIG_PATH_INFO, flags: u32) -> bool {
        path.flags = DISPLAYCONFIG_PATH_ACTIVE;
        path.sourceInfo.Anonymous.modeInfoIdx = u32::MAX;
        path.targetInfo.Anonymous.modeInfoIdx = u32::MAX;
        let code = SetDisplayConfig(
            1,
            &path,
            0,
            null(),
            SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | flags,
        );
        if code != 0 {
            record(&format!("Single output flags={flags} Windows error={code}"));
        }
        code == 0
    }
    unsafe fn virtual_only(&self, flags: u32) -> bool {
        self.paths
            .iter()
            .any(|p| p.targetInfo.targetAvailable != 0 && parsec(p) && Self::single(*p, flags))
    }
    unsafe fn sole(&self) -> bool {
        self.paths.len() == 1 && parsec(&self.paths[0])
    }
    fn panel(p: &DISPLAYCONFIG_PATH_INFO) -> bool {
        matches!(
            p.targetInfo.outputTechnology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
        )
    }
    fn signature(&self) -> Vec<(i32, u32, u32, i32, i32, u32, u32)> {
        let mut result = Vec::new();
        for p in &self.paths {
            if let Some(m) = self
                .modes
                .get(unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize)
            {
                if m.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                    continue;
                }
                let src = unsafe { m.Anonymous.sourceMode };
                let t = p.targetInfo;
                result.push((
                    t.adapterId.HighPart,
                    t.adapterId.LowPart,
                    t.id,
                    src.position.x,
                    src.position.y,
                    src.width,
                    src.height,
                ));
            }
        }
        result.sort();
        result
    }
    unsafe fn matches_active(&self) -> bool {
        Self::read().is_some_and(|now| {
            now.paths.len() == self.paths.len()
                && self.signature().len() == self.paths.len()
                && now.signature() == self.signature()
        })
    }
    unsafe fn restore(&self) {
        if self.matches_active() {
            record("Saved layout initially present");
        } else {
            record("Requesting saved layout");
        }
        let mut consecutive = 0;
        for i in 0..32 {
            if self.matches_active() {
                consecutive += 1;
                if consecutive >= 9 {
                    record("Original layout verified for two seconds");
                    return;
                }
            } else {
                consecutive = 0;
                if i % 5 == 0 {
                    let ok = self.apply(SDC_APPLY) || self.apply(SDC_APPLY | SDC_ALLOW_CHANGES);
                    record(&format!("Restore request accepted={ok}"));
                }
            }
            pause(250);
        }
        if !self.matches_active() {
            record("Original layout unavailable, requesting Windows saved configuration");
            if config(SDC_APPLY | SDC_USE_DATABASE_CURRENT) != 0 {
                config(SDC_APPLY | SDC_TOPOLOGY_INTERNAL);
            }
        }
        record(&format!(
            "Final physical layout {:?}",
            Self::read().map(|l| l.signature())
        ));
    }
}
fn pause(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms))
}
pub fn active() -> bool {
    STATE.with(|s| s.borrow().is_some())
}
unsafe fn bounds(c: HWND, show: bool) -> bool {
    SetWindowPos(
        c,
        HWND_TOPMOST,
        GetSystemMetrics(SM_XVIRTUALSCREEN),
        GetSystemMetrics(SM_YVIRTUALSCREEN),
        GetSystemMetrics(SM_CXVIRTUALSCREEN),
        GetSystemMetrics(SM_CYVIRTUALSCREEN),
        SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { 0 },
    ) != 0
}
unsafe fn create() -> HWND {
    let i = GetModuleHandleW(null());
    let wc = WNDCLASSW {
        lpfnWndProc: Some(DefWindowProcW),
        hInstance: i,
        lpszClassName: COVER,
        hbrBackground: GetStockObject(BLACK_BRUSH) as _,
        ..Default::default()
    };
    RegisterClassW(&wc);
    let c = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOPMOST,
        COVER,
        NAME,
        WS_POPUP,
        0,
        0,
        4,
        4,
        null_mut(),
        null_mut(),
        i,
        null(),
    );
    if c.is_null() {
        return c;
    }
    let mut a = 0;
    if SetLayeredWindowAttributes(c, 0, 255, LWA_ALPHA) == 0
        || SetWindowDisplayAffinity(c, WDA_EXCLUDEFROMCAPTURE) == 0
        || GetWindowDisplayAffinity(c, &mut a) == 0
        || a != WDA_EXCLUDEFROMCAPTURE
    {
        DestroyWindow(c);
        return null_mut();
    }
    c
}
pub unsafe fn check(h: HWND) -> bool {
    let c = create();
    if c.is_null() {
        return false;
    }
    STATE.with(|s| s.replace(Some(Active::Curtain(c))));
    CONFIRMED.store(1, Ordering::Relaxed);
    tick(h, TIMEOUT);
    let survived = active();
    CONFIRMED.store(0, Ordering::Relaxed);
    tick(h, TIMEOUT);
    let ok = survived
        && !active()
        && IsWindow(c) == 0
        && Layout::read().is_some()
        && hotkeys::available();
    record(&format!("Recovery check passed={ok}"));
    ok
}
pub unsafe fn stop(h: HWND) {
    KillTimer(h, TIMEOUT);
    KillTimer(h, REFRESH);
    CONFIRMED.store(0, Ordering::Relaxed);
    engine::set_busy(true);
    match STATE.with(|s| s.take()) {
        Some(Active::Compat(session)) => session.close(),
        Some(Active::Curtain(c)) => {
            DestroyWindow(c);
            record("Curtain closed");
        }
        None => (),
    }
    engine::set_busy(false);
}
fn ready() -> bool {
    let ok = hotkeys::recovery_ready();
    if !ok {
        record("Recovery shortcut unavailable");
        notify(Notice::NoShortcut);
    }
    ok
}
unsafe fn cover(h: HWND) -> bool {
    let c = create();
    if c.is_null() {
        return false;
    }
    if SetTimer(h, REFRESH, 500, None) == 0 || !bounds(c, true) {
        KillTimer(h, REFRESH);
        DestroyWindow(c);
        return false;
    }
    STATE.with(|s| s.replace(Some(Active::Curtain(c))));
    CONFIRMED.store(1, Ordering::Relaxed);
    MISSES.store(0, Ordering::Relaxed);
    true
}
pub unsafe fn curtain(h: HWND) {
    if active() || !local() || !ready() {
        return;
    }
    record("Curtain requested");
    if !cover(h) {
        notify(Notice::Failed);
    }
}
/// The adaptive route shared by the manual command and Parsec automation.
unsafe fn adaptive(h: HWND) -> bool {
    engine::set_busy(true);
    capture::remember();
    if vdd::version().is_none() {
        record("Parsec virtual display driver not available");
    }
    let ok = Layout::read()
        .is_some_and(|old| vdd::version().is_some() && compat::begin(h, old, Policy::Adaptive));
    if ok {
        capture::follow_main();
    }
    engine::set_busy(false);
    if ok {
        return true;
    }
    if engine::aborted() {
        record("Activation cancelled by a restore request");
        return false;
    }
    record("No usable virtual topology. Applying capture-excluded curtain");
    cover(h)
}
pub unsafe fn screens_off(h: HWND) {
    if active() || !local() || !ready() {
        return;
    }
    record("Screens off requested");
    let ok = adaptive(h);
    if engine::aborted() {
        return;
    }
    if !ok {
        notify(Notice::Failed);
    } else if outputs().is_none() {
        notify(if vdd::version().is_some() {
            Notice::CurtainOnly
        } else {
            Notice::DriverMissing
        });
    }
}
pub unsafe fn auto_start(h: HWND) -> bool {
    !active() && local() && ready() && adaptive(h)
}
pub unsafe fn advanced(h: HWND, policy: Policy, trial: bool) {
    if active() || !local() || !ready() {
        return;
    }
    let Some(old) = Layout::read() else {
        notify(Notice::Failed);
        return;
    };
    if vdd::version().is_none() {
        notify(Notice::DriverNeeded);
        return;
    }
    if policy == Policy::Black && !compat::has_external(&old) {
        notify(Notice::NoExternal);
        return;
    }
    record(&format!("Advanced mode {policy:?}, test={trial}"));
    engine::set_busy(true);
    capture::remember();
    let ok = compat::begin(h, old, policy);
    if ok {
        capture::follow_main();
    }
    engine::set_busy(false);
    if !ok {
        if !engine::aborted() {
            notify(Notice::Failed);
        }
    } else if trial {
        CONFIRMED.store(0, Ordering::Relaxed);
        if SetTimer(h, TIMEOUT, 60000, None) == 0 {
            stop(h);
        }
    }
}
/// Use the saved resolution and rate now if the virtual monitor is on.
pub unsafe fn apply_mode() {
    engine::set_busy(true);
    if active() {
        compat::apply_mode();
    } else {
        capture::remember();
        extra::apply_mode();
    }
    engine::set_busy(false);
}
/// Called twice a second. Cheap unless the desktop changed.
pub unsafe fn watch_virtual() {
    if active() || engine::busy() || !local() {
        return;
    }
    engine::set_busy(true);
    extra::watch();
    engine::set_busy(false);
}
/// Restore everything after the last Parsec client left, if the user wants that.
pub unsafe fn end_of_session(h: HWND) {
    if active() {
        stop(h);
    }
    if extra::present() {
        engine::set_busy(true);
        capture::remember();
        extra::off();
        engine::set_busy(false);
        capture::back();
        notify(Notice::VirtualOff);
    }
}
/// Whether the user's own virtual monitor is on, or will be after a restore.
pub fn virtual_on() -> bool {
    compat::keeps().unwrap_or_else(extra::present)
}
pub unsafe fn toggle_virtual() {
    if let Some(keep) = compat::keeps() {
        compat::set_keep(!keep);
        record(&format!("Virtual monitor stays after restore={}", !keep));
        return;
    }
    engine::set_busy(true);
    capture::remember();
    if extra::attached() {
        extra::off();
        notify(Notice::VirtualOff);
    } else if !local() {
        record("Not the console session");
    } else if vdd::version().is_none() {
        notify(Notice::DriverNeeded);
    } else if Layout::read().is_some_and(|l| l.paths.iter().any(|p| parsec(p))) {
        notify(Notice::VirtualInUse);
    } else {
        notify(if extra::on() {
            capture::again();
            Notice::VirtualOn
        } else {
            Notice::Failed
        });
    }
    engine::set_busy(false);
}
/// Makes a screen the Windows main one, only when the user asks for exactly that.
/// The change is not saved to the Windows settings.
pub unsafe fn make_main(key: Key) {
    if active() || !local() {
        return;
    }
    engine::set_busy(true);
    capture::remember();
    let moved = Layout::read().and_then(|l| compat::with_main(&l, key));
    let ok = moved.is_some_and(|l| {
        l.apply(SDC_VALIDATE) && l.apply(SDC_APPLY) && {
            pause(300);
            screens().iter().any(|s| s.main && s.key == key)
        }
    });
    engine::set_busy(false);
    record(&format!("Main screen changed={ok}"));
    if !ok {
        notify(Notice::Failed);
    }
}
/// Leave nothing behind when the app exits.
pub unsafe fn finish(h: HWND) {
    compat::set_keep(false);
    capture::remember();
    stop(h);
    engine::set_busy(true);
    extra::off();
    engine::set_busy(false);
}
pub struct Screen {
    pub name: String,
    pub main: bool,
    pub key: Key,
    /// Windows device name, like \\.\DISPLAY1.
    pub device: String,
    /// Stays the same after a restart of Windows, unlike the key.
    pub path: String,
}
pub unsafe fn screens() -> Vec<Screen> {
    let Some(l) = Layout::read() else {
        return vec![];
    };
    l.paths
        .iter()
        .filter_map(|p| {
            let s = compat::source(&l, p)?.Anonymous.sourceMode;
            let mut t = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            t.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
            t.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as _;
            t.header.adapterId = p.targetInfo.adapterId;
            t.header.id = p.targetInfo.id;
            let mut name = String::new();
            let mut path = String::new();
            if DisplayConfigGetDeviceInfo(&mut t.header) == 0 {
                let raw = &t.monitorFriendlyDeviceName;
                let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                name = String::from_utf16_lossy(&raw[..end]);
                let raw = &t.monitorDevicePath;
                let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
                path = String::from_utf16_lossy(&raw[..end]);
            }
            if Layout::panel(p) {
                name = "Built-in screen".into();
            } else if parsec(p) {
                name = "Virtual monitor".into();
                path = "virtual".into();
            } else if name.trim().is_empty() {
                name = "Monitor".into();
            }
            let mut d = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            d.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            d.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as _;
            d.header.adapterId = p.sourceInfo.adapterId;
            d.header.id = p.sourceInfo.id;
            DisplayConfigGetDeviceInfo(&mut d.header);
            let raw = &d.viewGdiDeviceName;
            let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
            Some(Screen {
                path,
                device: String::from_utf16_lossy(&raw[..end]),
                name: format!("{name} ({} \u{d7} {})", s.width, s.height),
                main: s.position.x == 0 && s.position.y == 0,
                key: compat::key(p),
            })
        })
        .collect()
}
pub unsafe fn keep(h: HWND) {
    if !active() || confirmed() {
        return;
    }
    record("Confirmed via tray or shortcut");
    KillTimer(h, TIMEOUT);
    CONFIRMED.store(1, Ordering::Relaxed);
}
pub fn status() -> &'static str {
    STATE.with(|s| match *s.borrow() {
        Some(Active::Compat(_)) if MISSES.load(Ordering::Relaxed) > 0 => {
            "Recovering display layout"
        }
        Some(Active::Compat(_)) if !confirmed() => "Virtual only • 60-second test",
        Some(Active::Compat(_)) if compat::output_count() == Some(0) => "Physical screens off",
        Some(Active::Compat(_)) => "Screens off • external monitors black",
        Some(Active::Curtain(_)) => "Black curtain • screens still powered",
        None => "",
    })
}
pub unsafe fn changed(h: HWND) {
    extra::prune();
    extra::look_soon();
    resize_cover();
    if STATE.with(|s| matches!(*s.borrow(), Some(Active::Compat(_)))) {
        engine::recheck_later(h);
    }
}
pub unsafe fn resize_cover() {
    let c = STATE.with(|s| match *s.borrow() {
        Some(Active::Compat(ref session)) => Some(session.guard),
        Some(Active::Curtain(c)) => Some(c),
        _ => None,
    });
    if let Some(c) = c {
        bounds(c, true);
    }
}
pub unsafe fn recheck(h: HWND) {
    tick(h, REFRESH)
}
pub unsafe fn tick(h: HWND, id: usize) {
    if id == TIMEOUT && !confirmed() {
        record("Test timeout");
        stop(h);
    } else if id == REFRESH && !compat::refresh() {
        resize_cover();
    }
}
fn retry_due(count: u32) -> bool {
    matches!(count, 1 | 3 | 6 | 10) || count % 4 == 0
}
/// A driver probe must never attach a monitor or change the active topology.
pub unsafe fn test_driver() -> bool {
    let before = Layout::read();
    let ok = vdd::version().is_some()
        && before.is_some_and(|l| l.apply(SDC_VALIDATE | SDC_ALLOW_CHANGES));
    record(&format!("Driver and layout validation={ok}"));
    ok
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "gives a virtual monitor a temporary size, like Parsec does for a client"]
    fn live_resize() {
        unsafe {
            let l = Layout::read().unwrap();
            let other = compat::offered(&l)
                .into_iter()
                .find(|m| m.w == 1920 && m.h == 1080 && !compat::showing(&l, *m))
                .expect("1920x1080 offered");
            let mut now = Layout::read().unwrap();
            let p = now.paths.iter().find(|p| parsec(p)).copied().unwrap();
            let at = p.sourceInfo.Anonymous.modeInfoIdx as usize;
            now.modes[at].Anonymous.sourceMode.width = other.w;
            now.modes[at].Anonymous.sourceMode.height = other.h;
            assert!(now.apply(SDC_APPLY | SDC_ALLOW_CHANGES));
        }
    }
    #[test]
    #[ignore = "takes a virtual monitor off the desktop, like Parsec does when a client leaves"]
    fn live_detach() {
        unsafe {
            let l = Layout::read().unwrap();
            assert!(l.paths.iter().any(|p| parsec(p)), "turn it on first");
            assert!(extra::physical(&l).apply(SDC_APPLY));
        }
    }
    #[test]
    #[ignore = "moves the real main screen for a moment and puts it back"]
    fn live_main_screen_round_trip() {
        unsafe {
            let before = Layout::read().unwrap();
            let list = screens();
            let main = list.iter().find(|s| s.main).unwrap().key;
            let other = list.iter().find(|s| !s.main).expect("needs two screens");
            make_main(other.key);
            let moved = screens().iter().any(|s| s.main && s.key == other.key);
            pause(1500);
            make_main(main);
            capture::back();
            if !before.matches_active() {
                before.restore();
            }
            assert!(moved);
            assert!(before.matches_active());
        }
    }
    #[test]
    fn recurring_retries_survive_old_fallback_threshold() {
        for n in (16..7200).step_by(4) {
            assert!(retry_due(n));
        }
    }
    #[test]
    fn layout_detects_position_and_resolution_changes() {
        let mut l = Layout {
            paths: vec![Default::default(); 3],
            modes: vec![Default::default(); 3],
        };
        for i in 0..3 {
            l.paths[i].targetInfo.id = i as _;
            l.paths[i].sourceInfo.Anonymous.modeInfoIdx = i as _;
            l.modes[i].infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
            l.modes[i].Anonymous.sourceMode.width = 1920;
            l.modes[i].Anonymous.sourceMode.height = 1080;
            l.modes[i].Anonymous.sourceMode.position.x = (i as i32 - 1) * 1920;
        }
        let original = l.signature();
        assert_eq!(original.len(), 3);
        l.paths.reverse();
        assert_eq!(original, l.signature());
        l.modes[0].Anonymous.sourceMode.position.x = 0;
        assert_ne!(original, l.signature());
        l.modes[0].Anonymous.sourceMode.position.x = -1920;
        l.modes[2].Anonymous.sourceMode.width = 1280;
        assert_ne!(original, l.signature());
    }
}
pub fn healthy() -> bool {
    active() && MISSES.load(Ordering::Relaxed) == 0
}
pub fn outputs() -> Option<usize> {
    compat::output_count()
}
pub unsafe fn expand() -> bool {
    compat::expand()
}
