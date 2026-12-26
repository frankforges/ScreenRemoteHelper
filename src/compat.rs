use super::*;
use crate::modes::{self, Mode};
use std::time::Instant;
use windows_sys::Win32::System::Power::*;
pub type Key = (i32, u32, u32);
/// Which physical outputs stay connected with a black picture.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Policy {
    /// Externals of a laptop, or the secondary monitors of a desktop.
    Adaptive,
    /// Every external output.
    Black,
    /// None. All physical outputs are disconnected.
    Virtual,
}
const SETTLE: u64 = 12;
const FLAP_WINDOW: u64 = 90;
/// Two dropouts close together mean the hardware reacts badly to losing its signal.
fn unstable(drops: &[u64]) -> bool {
    matches!(drops, [.., a, b] if *a >= SETTLE && b - a <= FLAP_WINDOW)
}
pub(super) fn key(p: &DISPLAYCONFIG_PATH_INFO) -> Key {
    let t = p.targetInfo;
    (t.adapterId.HighPart, t.adapterId.LowPart, t.id)
}

pub(super) struct Session {
    original: Layout,
    lease: Option<vdd::Display>,
    /// `original` without virtual monitors. Taken at the start, because Windows cannot
    /// identify a monitor any more once it is gone.
    physical: Layout,
    /// The virtual monitor belongs to Parsec or another app. Use it, never remove it.
    foreign: bool,
    /// Leave a virtual monitor next to the physical screens after restoring.
    keep: bool,
    pub(super) guard: HWND,
    black: HWND,
    previous_power: u32,
    last_clip: Option<RECT>,
    targets: Vec<Key>,
    policy: Policy,
    dimmed: Vec<Key>,
    began: Instant,
    missing: bool,
    drops: Vec<u64>,
}
pub(super) unsafe fn source(
    l: &Layout,
    p: &DISPLAYCONFIG_PATH_INFO,
) -> Option<DISPLAYCONFIG_MODE_INFO> {
    l.modes
        .get(p.sourceInfo.Anonymous.modeInfoIdx as usize)
        .copied()
        .filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE)
}
/// The same layout, shifted so that `main` sits at the origin.
pub(super) unsafe fn with_main(l: &Layout, main: Key) -> Option<Layout> {
    let p = l.paths.iter().find(|p| key(p) == main)?;
    let at = source(l, p)?.Anonymous.sourceMode.position;
    let mut out = l.clone();
    for m in &mut out.modes {
        if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
            let pos = &mut m.Anonymous.sourceMode.position;
            pos.x -= at.x;
            pos.y -= at.y;
        }
    }
    Some(out)
}
/// Everything the driver offers for the virtual monitor that is on right now.
pub(super) unsafe fn offered(l: &Layout) -> Vec<Mode> {
    let Some(p) = l.paths.iter().find(|p| parsec(p)) else {
        return vec![];
    };
    let mut s = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    s.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    s.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as _;
    s.header.adapterId = p.sourceInfo.adapterId;
    s.header.id = p.sourceInfo.id;
    let mut out: Vec<Mode> = vec![];
    if DisplayConfigGetDeviceInfo(&mut s.header) != 0 {
        return out;
    }
    let mut d = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as _,
        ..Default::default()
    };
    let mut i = 0;
    while EnumDisplaySettingsExW(s.viewGdiDeviceName.as_ptr(), i, &mut d, 0) != 0 {
        let m = Mode {
            w: d.dmPelsWidth,
            h: d.dmPelsHeight,
            hz: d.dmDisplayFrequency,
        };
        if !out.contains(&m) {
            out.push(m);
        }
        i += 1;
    }
    out
}
pub(super) unsafe fn showing(l: &Layout, m: Mode) -> bool {
    l.paths.iter().find(|p| parsec(p)).is_some_and(|p| {
        let r = p.targetInfo.refreshRate;
        let hz = (r.Numerator + r.Denominator / 2)
            .checked_div(r.Denominator)
            .unwrap_or(0);
        source(l, p).is_some_and(|s| {
            let s = s.Anonymous.sourceMode;
            (s.width, s.height, hz) == (m.w, m.h, m.hz)
        })
    })
}
unsafe fn external(p: &DISPLAYCONFIG_PATH_INFO) -> bool {
    !Layout::panel(p)
        && !parsec(p)
        && !matches!(
            p.targetInfo.outputTechnology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST
        )
}
// On a desktop, power down the physical primary first. A repeated stream
// interruption promotes it to a black output as well.
unsafe fn select(l: &Layout, policy: Policy) -> Vec<Key> {
    if policy == Policy::Virtual {
        return vec![];
    }
    let all = policy == Policy::Black;
    let panel = l.paths.iter().any(Layout::panel);
    l.paths
        .iter()
        .filter(|p| {
            external(p)
                && (all
                    || panel
                    || source(l, p).is_some_and(|m| {
                        let pos = m.Anonymous.sourceMode.position;
                        pos.x != 0 || pos.y != 0
                    }))
        })
        .map(key)
        .collect()
}
pub(super) unsafe fn has_external(l: &Layout) -> bool {
    !select(l, Policy::Black).is_empty()
}
/// Windows remembers the last layout used with the virtual monitor, even one applied
/// as temporary. Leave it a normal desktop, so a virtual monitor that Parsec adds by
/// itself later does not turn the physical screens off.
unsafe fn forget(old: &Layout) {
    let ok = extend(old, None);
    record(&format!("Normal layout saved for the virtual monitor={ok}"));
}
/// Physical screens where `old` has them, with the virtual monitor to their right.
pub(super) unsafe fn extend(old: &Layout, want: Option<Mode>) -> bool {
    let Some(cur) = Layout::read() else {
        return false;
    };
    let Some(mut vp) = cur.paths.iter().find(|p| parsec(p)).copied() else {
        return false;
    };
    let Some(mut v) = source(&cur, &vp) else {
        return false;
    };
    if let Some(m) = want {
        set_mode(&mut vp, &mut v, m);
    }
    let mut entries = vec![];
    for p in old.paths.iter().filter(|p| !parsec(p)) {
        let Some(m) = source(old, p) else {
            return false;
        };
        entries.push((*p, m));
    }
    entries.push((vp, v));
    let layout = beside(entries);
    layout.apply(SDC_VALIDATE | SDC_ALLOW_CHANGES)
        && layout.apply(SDC_APPLY | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE)
}
unsafe fn set_mode(p: &mut DISPLAYCONFIG_PATH_INFO, s: &mut DISPLAYCONFIG_MODE_INFO, m: Mode) {
    s.Anonymous.sourceMode.width = m.w;
    s.Anonymous.sourceMode.height = m.h;
    p.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
        Numerator: m.hz,
        Denominator: 1,
    };
    p.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
}
/// Keep every entry where it is and put the last one to the right of the others.
unsafe fn beside(mut entries: Vec<(DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_MODE_INFO)>) -> Layout {
    let last = entries.len() - 1;
    let right = entries[..last]
        .iter()
        .map(|(_, m)| {
            let s = m.Anonymous.sourceMode;
            s.position.x + s.width as i32
        })
        .max()
        .unwrap_or(0);
    entries[last].1.Anonymous.sourceMode.position = POINTL { x: right, y: 0 };
    index(entries)
}
pub(super) unsafe fn index(
    mut entries: Vec<(DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_MODE_INFO)>,
) -> Layout {
    for (i, (p, _)) in entries.iter_mut().enumerate() {
        p.flags = DISPLAYCONFIG_PATH_ACTIVE;
        p.sourceInfo.Anonymous.modeInfoIdx = i as _;
        p.targetInfo.Anonymous.modeInfoIdx = u32::MAX;
    }
    let (paths, modes) = entries.into_iter().unzip();
    Layout { paths, modes }
}
unsafe fn combine(mut entries: Vec<(DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_MODE_INFO)>) -> Layout {
    let mut x = 0;
    for (_, m) in entries.iter_mut() {
        m.Anonymous.sourceMode.position = POINTL { x, y: 0 };
        x += m.Anonymous.sourceMode.width as i32;
    }
    index(entries)
}
unsafe fn configure(old: &Layout, cur: &Layout, targets: &[Key], want: Option<Mode>) -> bool {
    if targets.is_empty() && want.is_none() {
        return cur.virtual_only(SDC_VALIDATE) && cur.virtual_only(SDC_APPLY);
    }
    let Some(vp) = cur.paths.iter().find(|p| parsec(p)) else {
        return false;
    };
    let Some(mut v) = source(cur, vp) else {
        return false;
    };
    let mut vp = *vp;
    if let Some(m) = want {
        set_mode(&mut vp, &mut v, m);
    }
    let mut entries = vec![(vp, v)];
    for k in targets {
        let Some((p, m)) = [cur, old].iter().find_map(|l| {
            let p = l.paths.iter().find(|p| key(p) == *k)?;
            Some((*p, source(l, p)?))
        }) else {
            return false;
        };
        entries.push((p, m));
    }
    let mut layout = combine(entries);
    let saved = layout.paths.clone();
    for i in 0..2 {
        for (n, (p, prev)) in layout.paths.iter_mut().zip(&saved).enumerate() {
            // Keep the rate of the virtual monitor, always the first entry.
            if n == 0 && i == 0 {
                continue;
            }
            if i == 0 {
                p.targetInfo.refreshRate = Default::default();
                p.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED;
            } else {
                *p = *prev;
                p.targetInfo.scaling = DISPLAYCONFIG_SCALING_PREFERRED;
            }
        }
        if layout.apply(SDC_VALIDATE | SDC_ALLOW_CHANGES)
            && layout.apply(SDC_APPLY | SDC_ALLOW_CHANGES)
        {
            record(&format!(
                "Applied temporary virtual desktop, black outputs={}",
                targets.len()
            ));
            return true;
        }
    }
    false
}
unsafe fn areas(l: &Layout, targets: &[Key]) -> Option<(RECT, RECT)> {
    if l.paths.len() != targets.len() + 1 {
        return None;
    }
    let vp = l.paths.iter().find(|p| parsec(p))?;
    let v = source(l, vp)?.Anonymous.sourceMode;
    if v.position.x != 0 || v.position.y != 0 {
        return None;
    }
    let work = RECT {
        left: 0,
        top: 0,
        right: v.width as i32,
        bottom: v.height as i32,
    };
    let mut strip = RECT {
        left: work.right,
        top: 0,
        right: work.right,
        bottom: 0,
    };
    for k in targets {
        let p = l.paths.iter().find(|p| key(p) == *k)?;
        let s = source(l, p)?.Anonymous.sourceMode;
        if s.position.x != strip.right || s.position.y != 0 {
            return None;
        }
        strip.right += s.width as i32;
        strip.bottom = strip.bottom.max(s.height as i32);
    }
    Some((work, strip))
}
fn same(a: RECT, b: RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}
unsafe fn black_window() -> HWND {
    let class = w!("ScreenRemoteHelper.ExternalBlack");
    let i = GetModuleHandleW(null());
    let wc = WNDCLASSW {
        hInstance: i,
        lpszClassName: class,
        lpfnWndProc: Some(DefWindowProcW),
        hbrBackground: GetStockObject(BLACK_BRUSH) as _,
        ..Default::default()
    };
    RegisterClassW(&wc);
    CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
        class,
        NAME,
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        i,
        null(),
    )
}
impl Session {
    unsafe fn cover(&mut self, l: &Layout) -> bool {
        let Some((work, screen)) = areas(l, &self.targets) else {
            return false;
        };
        if self.targets.is_empty() {
            self.release();
            ShowWindow(self.black, SW_HIDE);
            ShowWindow(self.guard, SW_HIDE);
            return true;
        }
        if SetWindowPos(
            self.black,
            HWND_TOPMOST,
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        ) == 0
        {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(self.black, &mut r) == 0 || !same(r, screen) {
            return false;
        }
        let mut actual = RECT::default();
        let desktop = RECT {
            left: GetSystemMetrics(SM_XVIRTUALSCREEN),
            top: GetSystemMetrics(SM_YVIRTUALSCREEN),
            right: GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        };
        if self.last_clip.is_none_or(|prev| !same(prev, work))
            || (GetClipCursor(&mut actual) != 0 && same(actual, desktop))
        {
            if ClipCursor(&work) != 0 {
                self.last_clip = Some(work);
            } else {
                record("Pointer confinement unavailable");
            }
        }
        // Keep the existing capture-excluded safety curtain above the opaque black
        // window on the external displays, never over the virtual desktop in steady state.
        if SetWindowPos(
            self.guard,
            HWND_TOPMOST,
            screen.left,
            screen.top,
            screen.right - screen.left,
            screen.bottom - screen.top,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        ) == 0
        {
            return false;
        }
        true
    }
    /// Lower the backlight once per set of black outputs.
    unsafe fn dim(&mut self, l: &Layout) {
        if self.targets.is_empty() || self.dimmed == self.targets {
            return;
        }
        if let Some((work, _)) = areas(l, &self.targets) {
            self.dimmed = self.targets.clone();
            brightness::dim_beyond(work.right);
        }
    }
    /// A desktop primary that keeps dropping and returning needs a signal.
    unsafe fn watch_dropouts(&mut self, all: &Layout) {
        if self.policy != Policy::Adaptive {
            return;
        }
        let missing = select(&self.original, Policy::Black)
            .iter()
            .filter(|k| !self.targets.contains(k))
            .any(|k| {
                !all.paths
                    .iter()
                    .any(|p| p.targetInfo.targetAvailable != 0 && key(p) == *k)
            });
        if missing && !self.missing {
            self.drops.push(self.began.elapsed().as_secs());
            record("Disconnected monitor dropped out");
            if unstable(&self.drops) {
                record("Repeated dropouts, keeping a black signal instead");
                self.policy = Policy::Black;
            }
        }
        self.missing = missing;
    }
    unsafe fn release(&mut self) {
        if let Some(clip) = self.last_clip.take() {
            let mut current = RECT::default();
            if GetClipCursor(&mut current) != 0 && same(current, clip) {
                ClipCursor(null());
            }
        }
    }
    /// Wait for the virtual monitor and bring the layout to the saved resolution.
    unsafe fn settle(&mut self) -> bool {
        let mut want = Some(modes::preference());
        for attempt in 0..44 {
            if engine::aborted() {
                break;
            }
            pause(180);
            bounds(self.guard, true);
            let Some(l) = Layout::read() else { continue };
            if !l.paths.iter().any(|p| parsec(p)) {
                // Windows may leave a new monitor off. Turn it on first.
                if attempt % 5 == 0 {
                    if let Some(all) = Layout::query(QDC_ALL_PATHS) {
                        all.virtual_only(SDC_APPLY);
                    }
                }
                continue;
            }
            let goal = want.and_then(|m| modes::pick(&offered(&l), m));
            if goal.is_none_or(|m| showing(&l, m)) && self.cover(&l) {
                record(&format!(
                    "Layout ready {:?}, wanted {}, using {}",
                    l.signature(),
                    modes::preference().text(),
                    goal.map_or("current".into(), |m| m.text())
                ));
                self.dim(&l);
                return true;
            }
            if attempt % 5 == 0 {
                if attempt >= 15 && want.take().is_some() {
                    record("Saved resolution not accepted, using the current one");
                }
                configure(&self.original, &l, &self.targets, want.and(goal));
            }
        }
        false
    }
    /// The driver reads custom modes only when a monitor connects. The curtain
    /// covers the physical screens meanwhile. If this fails, refresh keeps trying.
    unsafe fn reconnect(&mut self) {
        record("Reconnecting the virtual monitor to load a new mode");
        self.release();
        bounds(self.guard, true);
        drop(self.lease.take());
        pause(350);
        bounds(self.guard, true);
        self.lease = vdd::Display::connect();
        let ok = self.lease.is_some() && self.settle();
        record(&format!("Virtual monitor reconnected={ok}"));
    }
    pub(super) unsafe fn close(mut self) {
        self.release();
        bounds(self.guard, true);
        DestroyWindow(self.black);
        // Queued on another thread. It retries while the layout settles.
        brightness::restore();
        let had = self.original.paths.len() != self.physical.paths.len();
        let mut add = false;
        match self.lease.take().filter(|d| d.alive()) {
            // It was there before the session, so it simply stays.
            Some(lease) if self.keep && had && !self.foreign => extra::put(lease),
            lease => {
                let ours = lease.is_some();
                if ours {
                    forget(&self.physical);
                    bounds(self.guard, true);
                    pause(350);
                }
                drop(lease);
                pause(350);
                // Parsec may have removed its own monitor meanwhile.
                let gone = !Layout::query(QDC_ALL_PATHS).is_some_and(|l| {
                    l.paths
                        .iter()
                        .any(|p| p.targetInfo.targetAvailable != 0 && parsec(p))
                });
                if had && (ours || gone) {
                    self.original = self.physical.clone();
                }
                add = self.keep;
            }
        }
        self.original.restore();
        if add {
            extra::on();
        } else {
            // The resolution may have been changed during the session.
            extra::apply_mode();
        }
        DestroyWindow(self.guard);
        if self.previous_power != 0 {
            SetThreadExecutionState(self.previous_power | ES_CONTINUOUS);
        }
        record("Compatibility stopped");
    }
}
pub(super) unsafe fn begin(h: HWND, old: Layout, policy: Policy) -> bool {
    let guard = create();
    if guard.is_null() {
        return false;
    }
    let black = black_window();
    if black.is_null() || !bounds(guard, true) {
        DestroyWindow(guard);
        if !black.is_null() {
            DestroyWindow(black);
        }
        return false;
    }
    let mut session = Session {
        targets: select(&old, policy),
        policy,
        dimmed: vec![],
        began: Instant::now(),
        missing: false,
        drops: vec![],
        physical: extra::physical(&old),
        original: old,
        lease: None,
        foreign: false,
        keep: false,
        guard,
        black,
        last_clip: None,
        previous_power: SetThreadExecutionState(
            ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED,
        ),
    };
    record(&format!(
        "Screens off starting, {policy:?} {:?}",
        session.original.signature()
    ));
    let present = session.original.paths.iter().any(|p| parsec(p));
    session.lease = extra::take();
    session.keep = session.lease.is_some();
    session.foreign = present && !session.keep;
    if session.keep || session.foreign {
        record(&format!(
            "Using the virtual monitor already present, ours={}",
            session.keep
        ));
    } else {
        session.lease = vdd::Display::connect();
    }
    if (session.lease.is_some() || session.foreign)
        && session.settle()
        && SetTimer(h, REFRESH, 250, None) != 0
    {
        STATE.with(|s| s.replace(Some(Active::Compat(session))));
        CONFIRMED.store(1, Ordering::Relaxed);
        MISSES.store(0, Ordering::Relaxed);
        return true;
    }
    record("Compatibility activation failed, restoring");
    session.close();
    false
}
/// None outside a session. Otherwise whether a virtual monitor stays afterwards.
pub(super) fn keeps() -> Option<bool> {
    STATE.with(|s| match &*s.borrow() {
        Some(Active::Compat(session)) => Some(session.keep),
        _ => None,
    })
}
pub(super) fn set_keep(keep: bool) {
    STATE.with(|s| {
        if let Some(Active::Compat(session)) = &mut *s.borrow_mut() {
            session.keep = keep;
        }
    })
}
pub(super) unsafe fn apply_mode() {
    if !STATE.with(|s| matches!(*s.borrow(), Some(Active::Compat(_)))) {
        return;
    }
    let Some(Active::Compat(mut session)) = STATE.with(|s| s.take()) else {
        return;
    };
    let want = modes::preference();
    if let Some(l) = Layout::read() {
        let best = modes::pick(&offered(&l), want);
        if best != Some(want) && want.is_custom() && !session.foreign {
            session.reconnect();
        } else if let Some(m) = best {
            let ok = showing(&l, m) || configure(&session.original, &l, &session.targets, Some(m));
            record(&format!("Resolution changed to {}={ok}", m.text()));
        } else {
            record("Resolution not offered by the driver");
        }
    }
    STATE.with(|s| s.replace(Some(Active::Compat(session))));
}
pub(super) unsafe fn refresh() -> bool {
    if !STATE.with(|s| matches!(*s.borrow(), Some(Active::Compat(_)))) {
        return false;
    }
    // Do not hold a RefCell borrow while Windows can dispatch display-change messages.
    let Some(Active::Compat(mut session)) = STATE.with(|s| s.take()) else {
        return false;
    };
    let cur = Layout::read();
    if let Some(l) = &cur {
        if let Some(all) = Layout::query(QDC_ALL_PATHS) {
            session.targets.retain(|k| {
                all.paths
                    .iter()
                    .any(|p| p.targetInfo.targetAvailable != 0 && key(p) == *k)
            });
            session.watch_dropouts(&all);
            for t in select(&session.original, session.policy) {
                if !session.targets.contains(&t)
                    && all
                        .paths
                        .iter()
                        .any(|p| p.targetInfo.targetAvailable != 0 && key(p) == t)
                {
                    session.targets.push(t);
                }
            }
        }
        for p in &l.paths {
            if session.policy != Policy::Virtual
                && external(p)
                && !session.targets.contains(&key(p))
                && !session.original.paths.iter().any(|x| key(x) == key(p))
            {
                session.targets.push(key(p));
            }
        }
    }
    if cur.as_ref().is_some_and(|l| session.cover(l)) {
        if MISSES.swap(0, Ordering::Relaxed) > 0 {
            record("Compatibility recovered");
            // A monitor that came back may have reset its own backlight.
            session.dimmed.clear();
        }
        if let Some(l) = &cur {
            session.dim(l);
        }
    } else {
        session.release();
        bounds(session.guard, true);
        ShowWindow(session.black, SW_HIDE);
        let count = MISSES.fetch_add(1, Ordering::Relaxed) + 1;
        if retry_due(count) {
            if count == 1 {
                record(&format!(
                    "Compatibility display change, guarding desktop. Active {:?}, driver connection alive={}",
                    cur.as_ref().map(|l| l.signature()),
                    session.lease.as_ref().is_some_and(|d| d.alive())
                ));
            }
            if let Some(l) = cur {
                if l.paths.iter().any(|p| parsec(p)) {
                    if !configure(&session.original, &l, &session.targets, None) && !l.sole() {
                        l.virtual_only(SDC_APPLY);
                    }
                } else if let Some(all) = Layout::query(QDC_ALL_PATHS) {
                    if !all.virtual_only(SDC_APPLY) && (count == 4 || count % 20 == 0) {
                        drop(session.lease.take());
                        session.lease = vdd::Display::connect();
                        session.foreign = false;
                    }
                }
            }
        }
    }
    STATE.with(|s| s.replace(Some(Active::Compat(session))));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn laptop_desktop_and_multiple_outputs() {
        unsafe {
            let mut l = Layout {
                paths: vec![],
                modes: vec![],
            };
            for i in 0..3 {
                let mut m = DISPLAYCONFIG_MODE_INFO::default();
                m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
                m.Anonymous.sourceMode.position.x = 1920 * i;
                m.Anonymous.sourceMode.width = 1920;
                m.Anonymous.sourceMode.height = 1080;
                let mut p = DISPLAYCONFIG_PATH_INFO::default();
                p.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
                p.targetInfo.id = i as u32 + 20;
                p.sourceInfo.Anonymous.modeInfoIdx = i as u32;
                l.paths.push(p);
                l.modes.push(m);
                assert_eq!(select(&l, Policy::Adaptive).len(), i as usize);
                assert_eq!(select(&l, Policy::Black).len(), i as usize + 1);
                assert!(select(&l, Policy::Virtual).is_empty());
                l.paths[0].targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL;
                assert_eq!(select(&l, Policy::Adaptive).len(), i as usize);
                assert_eq!(select(&l, Policy::Black).len(), i as usize);
                l.paths[0].targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
            }
            let composed = combine(l.paths.into_iter().zip(l.modes).collect());
            assert_eq!(
                source(&composed, &composed.paths[2])
                    .unwrap()
                    .Anonymous
                    .sourceMode
                    .position
                    .x,
                3840
            );
        }
    }
    #[test]
    fn main_screen_moves_to_the_origin() {
        unsafe {
            let mut l = Layout {
                paths: vec![Default::default(); 2],
                modes: vec![Default::default(); 2],
            };
            for i in 0..2 {
                l.paths[i].targetInfo.id = i as _;
                l.paths[i].sourceInfo.Anonymous.modeInfoIdx = i as _;
                l.modes[i].infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
            }
            l.modes[1].Anonymous.sourceMode.position = POINTL { x: 3200, y: -80 };
            let new = with_main(&l, (0, 0, 1)).unwrap();
            let at = |i: usize| {
                let p = new.modes[i].Anonymous.sourceMode.position;
                (p.x, p.y)
            };
            assert_eq!((at(0), at(1)), ((-3200, 80), (0, 0)));
            assert!(with_main(&l, (0, 0, 9)).is_none());
        }
    }
    #[test]
    fn repeated_dropouts_need_a_signal() {
        assert!(!unstable(&[]));
        assert!(!unstable(&[20]));
        assert!(!unstable(&[3, 20]));
        assert!(!unstable(&[20, 200]));
        assert!(unstable(&[20, 55]));
        assert!(unstable(&[3, 20, 55]));
    }
    #[test]
    fn remembered_layout_keeps_physical_positions() {
        unsafe {
            let at = |x, w| {
                let mut m = DISPLAYCONFIG_MODE_INFO::default();
                m.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
                m.Anonymous.sourceMode.position.x = x;
                m.Anonymous.sourceMode.width = w;
                (DISPLAYCONFIG_PATH_INFO::default(), m)
            };
            let l = beside(vec![at(0, 3200), at(-1920, 1920), at(0, 3200)]);
            let x = |i: usize| {
                source(&l, &l.paths[i])
                    .unwrap()
                    .Anonymous
                    .sourceMode
                    .position
                    .x
            };
            assert_eq!((x(0), x(1), x(2)), (0, -1920, 3200));
        }
    }
    #[test]
    fn virtual_primary_and_black_extension() {
        unsafe {
            for (w, h) in [(1920, 1080), (3200, 1800), (2560, 1440)] {
                let mut v = DISPLAYCONFIG_MODE_INFO::default();
                v.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
                v.Anonymous.sourceMode.width = w;
                v.Anonymous.sourceMode.height = h;
                v.Anonymous.sourceMode.position.x = -1920;
                let mut s = v;
                s.Anonymous.sourceMode.width = 3840;
                s.Anonymous.sourceMode.height = 2160;
                let l = combine(vec![(Default::default(), v), (Default::default(), s)]);
                let a = source(&l, &l.paths[0]).unwrap().Anonymous.sourceMode;
                let b = source(&l, &l.paths[1]).unwrap().Anonymous.sourceMode;
                assert_eq!(
                    (a.position.x, a.position.y, a.width, a.height),
                    (0, 0, w, h)
                );
                assert_eq!(
                    (b.position.x, b.position.y, b.width, b.height),
                    (w as i32, 0, 3840, 2160)
                );
                assert_eq!(l.paths.len(), 2);
            }
        }
    }
}

pub(super) unsafe fn expand() -> bool {
    STATE.with(|s| {
        let mut b = s.borrow_mut();
        let Some(Active::Compat(session)) = b.as_mut() else {
            return false;
        };
        if session.policy != Policy::Adaptive {
            return false;
        }
        session.policy = Policy::Black;
        let extra = select(&session.original, Policy::Black);
        let old = session.targets.len();
        for t in extra {
            if !session.targets.contains(&t) {
                session.targets.push(t)
            }
        }
        session.targets.len() > old
    })
}
pub(super) fn output_count() -> Option<usize> {
    STATE.with(|s| match &*s.borrow() {
        Some(Active::Compat(session)) => Some(session.targets.len()),
        _ => None,
    })
}
