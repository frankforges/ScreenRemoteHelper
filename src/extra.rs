//! A virtual monitor the user adds by hand, next to the physical screens. It is
//! independent of Screens off, which borrows it when present and gives it back.
use super::*;
use crate::modes;
use std::cell::Cell;
use std::time::{Duration, Instant};
thread_local! {
 static LEASE:RefCell<Option<vdd::Display>>=const {RefCell::new(None)};
 /// The desktop when the virtual monitor was last seen on it.
 static LAST:RefCell<Option<Layout>>=const {RefCell::new(None)};
 /// When to look at the desktop again, and when the monitor was last put back.
 static DUE:Cell<Option<Instant>>=const {Cell::new(None)};
 /// First correction of the size within a minute, and how many so far.
 static RESIZED:Cell<Option<(Instant,u32)>>=const {Cell::new(None)};
 static PUT_BACK:Cell<Option<Instant>>=const {Cell::new(None)};
}
pub(super) fn take() -> Option<vdd::Display> {
    LEASE.with(|l| l.take()).filter(|d| d.alive())
}
pub(super) fn put(d: vdd::Display) {
    LEASE.with(|l| l.replace(Some(d)));
}
pub(super) fn present() -> bool {
    LEASE.with(|l| l.borrow().as_ref().is_some_and(|d| d.alive()))
}
/// The layout without virtual monitors, with a physical screen at the origin.
pub(super) unsafe fn physical(l: &Layout) -> Layout {
    let entries: Vec<_> = l
        .paths
        .iter()
        .filter(|p| !parsec(p))
        .filter_map(|p| Some((*p, compat::source(l, p)?)))
        .collect();
    let out = compat::index(entries);
    let at_origin = |p: &DISPLAYCONFIG_PATH_INFO| {
        compat::source(&out, p).is_some_and(|m| {
            let at = m.Anonymous.sourceMode.position;
            at.x == 0 && at.y == 0
        })
    };
    if out.paths.iter().any(at_origin) {
        return out;
    }
    // The main screen was virtual. A built-in panel is the natural one to go back to.
    let next = out.paths.iter().find(|p| Layout::panel(p));
    match next.or(out.paths.first()).map(compat::key) {
        Some(k) => compat::with_main(&out, k).unwrap_or(out),
        None => out,
    }
}
fn contains(all: &Layout, part: &Layout) -> bool {
    let all = all.signature();
    part.signature().iter().all(|s| all.contains(s))
}
/// The driver connection can outlive the monitor's place on the desktop: Parsec puts
/// back an older layout when a client leaves.
pub(super) unsafe fn attached() -> bool {
    present() && Layout::read().is_some_and(|l| l.paths.iter().any(|p| parsec(p)))
}
/// Other programs change the desktop in several steps, so look a little later.
pub(super) fn look_soon() {
    if present() {
        DUE.set(Some(Instant::now() + Duration::from_secs(2)));
    }
}
/// Put the monitor back if something else took it off the desktop. When that happens
/// again right away somebody means it, so it is turned off for good.
pub(super) unsafe fn watch() {
    if DUE.get().is_none_or(|d| Instant::now() < d) {
        return;
    }
    DUE.set(None);
    if !present() {
        return;
    }
    if attached() {
        let Some(l) = Layout::read() else { return };
        if chosen_size(&l) {
            LAST.with(|x| x.replace(Some(l)));
        } else {
            keep_size(&l);
        }
        return;
    }
    let again = PUT_BACK
        .get()
        .is_some_and(|t| t.elapsed() < Duration::from_secs(30));
    if !again {
        record("Something else took the virtual monitor off the desktop, putting it back");
        PUT_BACK.set(Some(Instant::now()));
        if on() {
            capture::again();
            notify(Notice::VirtualBack);
            return;
        }
    }
    record("Virtual monitor was taken off again, leaving it off");
    off();
    notify(Notice::VirtualGone);
}
/// Parsec can resize the monitor to suit the client. The size picked in the tray wins,
/// but after three corrections in a minute the other program gets its way.
unsafe fn keep_size(l: &Layout) {
    let (first, count) = RESIZED
        .get()
        .filter(|(t, _)| t.elapsed() < Duration::from_secs(60))
        .unwrap_or((Instant::now(), 0));
    if count >= 3 {
        if count == 3 {
            record("The size keeps changing, leaving it alone");
        }
        RESIZED.set(Some((first, 4)));
        return;
    }
    RESIZED.set(Some((first, count + 1)));
    let real = physical(l);
    let ok = put_back(&real)
        || compat::extend(&real, modes::pick(&compat::offered(l), modes::preference()));
    record(&format!(
        "Another program resized the virtual monitor, size put back={ok}"
    ));
}
/// Whether the virtual monitor has the size picked in the tray, or the nearest offered.
unsafe fn chosen_size(l: &Layout) -> bool {
    modes::pick(&compat::offered(l), modes::preference()).is_none_or(|m| compat::showing(l, m))
}
/// The same place and size as before, if the real screens did not change.
unsafe fn put_back(old: &Layout) -> bool {
    LAST.with(|l| {
        l.borrow().as_ref().is_some_and(|l| {
            physical(l).signature() == old.signature()
                && l.apply(SDC_VALIDATE)
                && l.apply(SDC_APPLY)
        })
    })
}
pub(super) unsafe fn on() -> bool {
    if attached() {
        return true;
    }
    let Some(old) = Layout::read() else {
        return false;
    };
    let old = physical(&old);
    let kept = take();
    if kept.is_some() {
        put_back(&old);
    }
    let Some(lease) = kept.or_else(vdd::Display::connect) else {
        record("Virtual monitor could not be created");
        return false;
    };
    for attempt in 0..30 {
        pause(180);
        let Some(l) = Layout::read() else { continue };
        if !l.paths.iter().any(|p| parsec(p)) {
            if attempt % 5 == 2 {
                config(SDC_APPLY | SDC_TOPOLOGY_EXTEND);
            }
            continue;
        }
        let goal = modes::pick(&compat::offered(&l), modes::preference());
        if chosen_size(&l) && contains(&l, &old) {
            record(&format!("Virtual monitor added {:?}", l.signature()));
            put(lease);
            LAST.with(|x| x.replace(Some(l)));
            return true;
        }
        if attempt % 5 == 0 {
            compat::extend(&old, goal);
        }
    }
    record("Virtual monitor did not settle, removing it");
    drop(lease);
    pause(350);
    old.restore();
    false
}
pub(super) unsafe fn off() {
    let Some(lease) = LEASE.with(|l| l.take()) else {
        return;
    };
    let old = Layout::read().map(|l| physical(&l));
    drop(lease);
    pause(500);
    match old {
        Some(l) if !l.paths.is_empty() => {
            if !l.matches_active() {
                l.restore();
            }
        }
        _ => {
            config(SDC_APPLY | SDC_USE_DATABASE_CURRENT);
        }
    }
    record("Virtual monitor removed");
}
pub(super) unsafe fn apply_mode() {
    if !present() {
        return;
    }
    let want = modes::preference();
    let Some(l) = Layout::read() else { return };
    let best = modes::pick(&compat::offered(&l), want);
    if best != Some(want) && want.is_custom() {
        // The driver reads custom modes only when a monitor connects.
        off();
        if !on() {
            notify(Notice::Failed);
        }
    } else if let Some(m) = best.filter(|m| !compat::showing(&l, *m)) {
        let ok = compat::extend(&physical(&l), Some(m));
        record(&format!("Virtual monitor changed to {}={ok}", m.text()));
    }
}
/// Forget a monitor whose driver connection ended by itself.
pub(super) fn prune() {
    if LEASE.with(|l| l.borrow().is_some()) && !present() {
        LEASE.with(|l| l.take());
        record("Virtual monitor was lost");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_layout_always_has_a_main_screen() {
        unsafe {
            let mut l = Layout {
                paths: vec![Default::default(); 2],
                modes: vec![Default::default(); 2],
            };
            for i in 0..2 {
                l.paths[i].targetInfo.id = i as _;
                l.paths[i].sourceInfo.Anonymous.modeInfoIdx = i as _;
                l.modes[i].infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
                l.modes[i].Anonymous.sourceMode.width = 1920;
                l.modes[i].Anonymous.sourceMode.height = 1080;
                l.modes[i].Anonymous.sourceMode.position.x = (i as i32 + 1) * 1920;
            }
            let p = physical(&l);
            let x: Vec<i32> = p.signature().iter().map(|s| s.3).collect();
            assert_eq!(x, vec![0, 1920]);
            assert!(contains(&p, &p) && !contains(&p, &l));
            // With a built-in panel, that one becomes the main screen.
            l.paths[1].targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL;
            let mut s: Vec<_> = physical(&l)
                .signature()
                .iter()
                .map(|s| (s.2, s.3))
                .collect();
            s.sort();
            assert_eq!(s, vec![(0, -1920), (1, 0)]);
        }
    }
}
