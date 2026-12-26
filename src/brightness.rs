//! Lowers the backlight of external monitors that stay on with a black picture.
//! DDC/CI is slow and unreliable through docks, so it runs on its own thread and
//! every failure is harmless. Original values are written to disk before the
//! first change, so a crash cannot lose them.
use super::*;
use std::{
    sync::{mpsc, OnceLock},
    time::Duration,
};
use windows_sys::Win32::Graphics::Gdi::*;
const BRIGHTNESS: u8 = 0x10;
enum Job {
    /// Dim every monitor whose left edge is at or beyond this coordinate.
    Dim(i32),
    Restore,
    Flush(mpsc::Sender<()>),
}
static JOBS: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();

pub fn install() {
    let (tx, rx) = mpsc::channel();
    if JOBS.set(Mutex::new(tx)).is_err() {
        return;
    }
    std::thread::spawn(move || {
        unsafe {
            use windows_sys::Win32::UI::HiDpi::*;
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let mut saved = load();
        for job in rx {
            match job {
                Job::Dim(left) => unsafe { dim(&mut saved, left) },
                Job::Restore => unsafe { bring_back(&mut saved) },
                Job::Flush(done) => {
                    let _ = done.send(());
                }
            }
        }
    });
    // Undo anything a previous run could not.
    restore();
}
fn send(job: Job) {
    if let Some(tx) = JOBS.get() {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(job);
    }
}
pub fn dim_beyond(left: i32) {
    if settings::dimming() {
        send(Job::Dim(left));
    }
}
pub fn restore() {
    send(Job::Restore);
}
/// Give queued work a bounded chance to finish before the process exits.
pub fn flush() {
    let (tx, rx) = mpsc::channel();
    send(Job::Flush(tx));
    let _ = rx.recv_timeout(Duration::from_secs(6));
}

type Saved = Vec<(u32, String)>;
fn file() -> PathBuf {
    settings::path("brightness")
}
fn decode(text: &str) -> Saved {
    text.lines()
        .filter_map(|l| {
            let (v, id) = l.split_once('\t')?;
            Some((v.parse().ok()?, id.to_string())).filter(|(_, id)| !id.is_empty())
        })
        .collect()
}
fn encode(saved: &Saved) -> String {
    saved.iter().map(|(v, id)| format!("{v}\t{id}\n")).collect()
}
fn load() -> Saved {
    std::fs::read_to_string(file())
        .map(|t| decode(&t))
        .unwrap_or_default()
}
fn store(saved: &Saved) -> bool {
    let p = file();
    if saved.is_empty() {
        return std::fs::remove_file(p).is_ok();
    }
    std::fs::create_dir_all(p.parent().unwrap()).is_ok() && std::fs::write(p, encode(saved)).is_ok()
}

struct Monitor {
    handle: HANDLE,
    id: String,
    left: i32,
}
impl Drop for Monitor {
    fn drop(&mut self) {
        unsafe { DestroyPhysicalMonitor(self.handle) };
    }
}
// DDC/CI needs a pause between commands. Without it a display can repeat an old reply.
fn settle() {
    std::thread::sleep(Duration::from_millis(60));
}
impl Monitor {
    unsafe fn once(&self) -> Option<(u32, u32)> {
        let (mut cur, mut max) = (0, 0);
        settle();
        (GetVCPFeatureAndVCPFeatureReply(self.handle, BRIGHTNESS, null_mut(), &mut cur, &mut max)
            != 0
            && max > 0
            && cur <= max)
            .then_some((cur, max))
    }
    /// Two equal answers in a row, or nothing.
    unsafe fn read(&self) -> Option<u32> {
        let first = self.once()?;
        (self.once()? == first).then_some(first.0)
    }
    unsafe fn write(&self, value: u32) -> bool {
        settle();
        SetVCPFeature(self.handle, BRIGHTNESS, value) != 0
    }
}
unsafe extern "system" fn collect(m: HMONITOR, _: HDC, _: *mut RECT, out: LPARAM) -> i32 {
    (*(out as *mut Vec<HMONITOR>)).push(m);
    1
}
unsafe fn monitors() -> Vec<Monitor> {
    let mut handles: Vec<HMONITOR> = vec![];
    EnumDisplayMonitors(
        null_mut(),
        null(),
        Some(collect),
        &mut handles as *mut _ as LPARAM,
    );
    let mut out = vec![];
    for m in handles {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as _;
        let mut dev = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as _,
            ..Default::default()
        };
        if GetMonitorInfoW(m, (&mut info as *mut MONITORINFOEXW).cast()) == 0
            || EnumDisplayDevicesW(
                info.szDevice.as_ptr(),
                0,
                &mut dev,
                EDD_GET_DEVICE_INTERFACE_NAME,
            ) == 0
        {
            continue;
        }
        let end = dev.DeviceID.iter().position(|&c| c == 0).unwrap_or(0);
        let id = String::from_utf16_lossy(&dev.DeviceID[..end]);
        let mut n = 0;
        if id.is_empty() || GetNumberOfPhysicalMonitorsFromHMONITOR(m, &mut n) == 0 || n == 0 {
            continue;
        }
        let mut list = vec![PHYSICAL_MONITOR::default(); n as usize];
        if GetPhysicalMonitorsFromHMONITOR(m, n, list.as_mut_ptr()) == 0 {
            continue;
        }
        let left = info.monitorInfo.rcMonitor.left;
        let mut found: Vec<Monitor> = list
            .iter()
            .map(|p| Monitor {
                handle: p.hPhysicalMonitor,
                id: id.clone(),
                left,
            })
            .collect();
        // Mirrored monitors share one id here, so a value could not be matched back.
        if found.len() == 1 {
            out.append(&mut found);
        }
    }
    out
}
unsafe fn dim(saved: &mut Saved, left: i32) {
    for m in monitors().iter().filter(|m| m.left >= left) {
        let Some(now) = m.read() else {
            record("External brightness control unavailable");
            continue;
        };
        if now == 0 {
            continue;
        }
        // An existing entry is the real original. Never replace it.
        if !saved.iter().any(|(_, id)| *id == m.id) {
            saved.push((now, m.id.clone()));
            if !store(saved) {
                saved.pop();
                record("Cannot save external brightness, leaving it unchanged");
                continue;
            }
        }
        let sent = m.write(0);
        let now = m.read();
        record(&format!(
            "External brightness lowered={sent}, reads {now:?}"
        ));
    }
}
unsafe fn bring_back(saved: &mut Saved) {
    // The layout may still be changing, so allow a few passes.
    for pass in 0..6 {
        if saved.is_empty() {
            return;
        }
        if pass > 0 {
            std::thread::sleep(Duration::from_millis(400));
        }
        let present = monitors();
        let before = saved.len();
        saved.retain(|(value, id)| {
            let Some(m) = present.iter().find(|m| m.id == *id) else {
                return true;
            };
            if !m.write(*value) {
                return true;
            }
            let verified = m.read() == Some(*value);
            if verified || pass == 5 {
                record(&format!(
                    "External brightness restored, verified={verified}"
                ));
                return false;
            }
            true
        });
        if saved.len() != before {
            store(saved);
        }
    }
    if !saved.is_empty() {
        record("External brightness still to restore, will retry");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_values_round_trip_and_ignore_damage() {
        let s = vec![(20, "\\\\?\\DISPLAY#A#1".to_string()), (75, "b".into())];
        assert_eq!(decode(&encode(&s)), s);
        assert_eq!(decode("x\ty\n5\n7\t\n9\tok"), vec![(9, "ok".to_string())]);
    }
}
