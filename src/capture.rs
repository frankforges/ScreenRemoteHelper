//! Which screen Parsec captures. Parsec keeps the choice in its config.json and
//! reads it when its interface process starts. The host process restarts that one
//! by itself, applies the new value and keeps its clients connected.
use super::*;
use std::cell::RefCell;
use std::ffi::c_void;
use windows_sys::core::GUID;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::*;

const KEY: &str = "host_output";
/// The chosen screen by its lasting name. Parsec's own ID changes with every Windows start.
const CHOICE: &str = "parsec-screen";

/// The byte range of `"key": { ... }` in the settings object, and where that
/// object's contents begin. Text inside strings is never mistaken for structure.
fn locate(s: &str, key: &str) -> Option<(usize, Option<(usize, usize)>)> {
    let b = s.as_bytes();
    let (mut i, mut depth, mut body, mut start) = (0, 0, None, None);
    while i < b.len() {
        match b[i] {
            b'"' => {
                let from = i;
                i += 1;
                while *b.get(i)? != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                if depth == 1 && start.is_none() && &s[from + 1..i] == key {
                    let rest = s[i + 1..].trim_start();
                    if rest.starts_with(':') && rest[1..].trim_start().starts_with('{') {
                        start = Some(from);
                    }
                }
            }
            b'{' => {
                depth += 1;
                body = body.or(Some(i + 1));
            }
            b'}' => {
                depth -= 1;
                if let (1, Some(from)) = (depth, start) {
                    return Some((body?, Some((from, i + 1))));
                }
                if depth == 0 {
                    return Some((body?, None));
                }
            }
            _ => (),
        }
        i += 1;
    }
    None
}
fn value(s: &str) -> Option<String> {
    let (_, span) = locate(s, KEY)?;
    let (a, b) = span?;
    let (_, rest) = s[a..b].split_once("\"value\"")?;
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let v = rest.strip_prefix('"')?.split('"').next()?;
    (!v.is_empty()).then(|| v.to_string())
}
/// The same file with only this entry changed, or removed for Parsec's default.
fn with_value(s: &str, id: Option<&str>) -> Option<String> {
    let (body, span) = locate(s, KEY)?;
    let entry = id.map(|id| format!("\"{KEY}\": {{\n\t\t\t\"value\": \"{id}\"\n\t\t}}"));
    let out = match (entry, span) {
        (Some(e), Some((a, b))) => format!("{}{e}{}", &s[..a], &s[b..]),
        (Some(e), None) => {
            let comma = if s[body..].trim_start().starts_with('}') {
                "\n\t"
            } else {
                ","
            };
            format!("{}\n\t\t{e}{comma}{}", &s[..body], &s[body..])
        }
        (None, Some((a, b))) => match s[b..].trim_start().strip_prefix(',') {
            Some(rest) => format!("{}{}", &s[..a], rest.trim_start()),
            None => {
                let head = s[..a].trim_end();
                format!("{}{}", head.strip_suffix(',').unwrap_or(head), &s[b..])
            }
        },
        (None, None) => s.to_string(),
    };
    (value(&out).as_deref() == id).then_some(out)
}
/// Parsec names a screen by its adapter, its place in the DXGI list and its monitor.
fn id(low: u32, high: i32, index: u32, monitor: &str) -> String {
    let hash = format!("[{}] {monitor}", index + 1)
        .bytes()
        .fold(5381u32, |h, c| {
            h.wrapping_mul(33).wrapping_add(c as i8 as u32)
        });
    format!("{low}{high}-{hash}")
}
fn text(raw: &[u16]) -> String {
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..end])
}
#[repr(C)]
struct AdapterDesc {
    name: [u16; 128],
    ids: [u32; 4],
    memory: [usize; 3],
    low: u32,
    high: i32,
}
#[repr(C)]
struct OutputDesc {
    device: [u16; 32],
    area: RECT,
    attached: i32,
    rotation: i32,
    monitor: *mut c_void,
}
#[link(name = "dxgi")]
extern "system" {
    fn CreateDXGIFactory1(iid: *const GUID, out: *mut *mut c_void) -> i32;
}
/// A COM object, released on drop.
struct Com(*mut c_void);
impl Com {
    unsafe fn slot(&self, n: usize) -> *const c_void {
        *(*(self.0 as *const *const *const c_void)).add(n)
    }
    /// EnumAdapters and EnumOutputs share slot 7 and this signature.
    unsafe fn child(&self, n: u32) -> Option<Com> {
        type F = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
        let f: F = std::mem::transmute(self.slot(7));
        let mut out = null_mut();
        // Lazy on purpose: a null Com must never exist, because dropping it crashes.
        (f(self.0, n, &mut out) >= 0 && !out.is_null()).then(|| Com(out))
    }
    unsafe fn desc<T>(&self, slot: usize) -> Option<T> {
        type F = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
        let f: F = std::mem::transmute(self.slot(slot));
        let mut d = std::mem::MaybeUninit::<T>::zeroed();
        (f(self.0, d.as_mut_ptr().cast()) >= 0).then(|| d.assume_init())
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            type F = unsafe extern "system" fn(*mut c_void) -> u32;
            let f: F = std::mem::transmute(self.slot(2));
            f(self.0);
        }
    }
}
/// Windows device name and Parsec ID of every screen.
unsafe fn outputs() -> Vec<(String, String)> {
    const FACTORY: GUID = GUID::from_u128(0x7b7166ec_21c7_44ae_b21a_c9ae321ae369);
    let mut raw = null_mut();
    if CreateDXGIFactory1(&FACTORY, &mut raw) < 0 || raw.is_null() {
        return vec![];
    }
    let factory = Com(raw);
    let mut all = vec![];
    for adapter in (0..).map_while(|n| factory.child(n)) {
        let Some(a) = adapter.desc::<AdapterDesc>(8) else {
            continue;
        };
        for (n, output) in (0..).map_while(|n| adapter.child(n)).enumerate() {
            let Some(o) = output.desc::<OutputDesc>(7) else {
                continue;
            };
            let mut d = DISPLAY_DEVICEW {
                cb: size_of::<DISPLAY_DEVICEW>() as _,
                ..Default::default()
            };
            let device = text(&o.device);
            let monitor = if EnumDisplayDevicesW(o.device.as_ptr(), 0, &mut d, 0) != 0 {
                text(&d.DeviceString)
            } else {
                device.clone()
            };
            all.push((device, id(a.low, a.high, n as u32, &monitor)));
        }
    }
    all
}
fn config() -> Option<PathBuf> {
    ["ProgramData", "APPDATA"]
        .iter()
        .filter_map(|dir| {
            Some(
                PathBuf::from(std::env::var_os(dir)?)
                    .join("Parsec")
                    .join("config.json"),
            )
        })
        .filter(|p| p.is_file())
        .max_by_key(|p| {
            p.with_file_name("log.txt")
                .metadata()
                .and_then(|m| m.modified())
                .ok()
        })
}
fn saved() -> Option<String> {
    value(&std::fs::read_to_string(config()?).ok()?)
}
/// Every running parsecd as (process, parent).
unsafe fn processes() -> Vec<(u32, u32)> {
    let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if snap == INVALID_HANDLE_VALUE {
        return vec![];
    }
    let mut e = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as _,
        ..Default::default()
    };
    let mut all = vec![];
    let mut more = Process32FirstW(snap, &mut e);
    while more != 0 {
        if text(&e.szExeFile).eq_ignore_ascii_case("parsecd.exe") {
            all.push((e.th32ProcessID, e.th32ParentProcessID));
        }
        more = Process32NextW(snap, &mut e);
    }
    CloseHandle(snap);
    all
}
/// Parsec's interface: a parsecd in this session started by the host's parsecd.
unsafe fn interface(all: &[(u32, u32)]) -> Option<u32> {
    let session = |p| {
        let mut s = 0;
        (ProcessIdToSessionId(p, &mut s) != 0).then_some(s)
    };
    let mine = session(GetCurrentProcessId())?;
    all.iter()
        .find(|(p, parent)| all.iter().any(|(q, _)| q == parent) && session(*p) == Some(mine))
        .map(|(p, _)| *p)
}
#[derive(PartialEq, Debug)]
enum Applied {
    Now,
    NextStart,
    Failed,
}
unsafe fn set(id: Option<&str>) -> Applied {
    let Some(path) = config() else {
        return Applied::Failed;
    };
    let Ok(old) = std::fs::read_to_string(&path) else {
        return Applied::Failed;
    };
    let Some(new) = with_value(&old, id) else {
        return Applied::Failed;
    };
    if new != old && std::fs::write(&path, &new).is_err() {
        let _ = std::fs::write(&path, &old);
        return Applied::Failed;
    }
    // After the write, so an interface that starts right now is not missed.
    // Without a host to start it again, closing Parsec would end the connection.
    let ui = interface(&processes());
    let handle = ui.map_or(null_mut(), |p| {
        OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, p)
    });
    if handle.is_null() {
        return Applied::NextStart;
    }
    let closed = TerminateProcess(handle, 0) != 0 && WaitForSingleObject(handle, 2000) == 0;
    CloseHandle(handle);
    if !closed {
        return Applied::NextStart;
    }
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if interface(&processes()).is_some_and(|p| Some(p) != ui) {
            return Applied::Now;
        }
    }
    Applied::Failed
}
/// The screens, with the one Parsec is set to. `None` means it follows the main one.
pub unsafe fn choices() -> (Vec<privacy::Screen>, Option<privacy::Key>) {
    let screens = privacy::screens();
    let now = saved().and_then(|v| {
        let device = outputs().into_iter().find(|o| o.1 == v)?.0;
        Some(screens.iter().find(|s| s.device == device)?.key)
    });
    (screens, now)
}
unsafe fn id_of(key: privacy::Key) -> Option<String> {
    let device = privacy::screens()
        .into_iter()
        .find(|s| s.key == key)?
        .device;
    outputs().into_iter().find(|o| o.0 == device).map(|o| o.1)
}
/// Apply the remembered screen if it is connected and Parsec names none right now.
/// Another valid screen means somebody chose it in Parsec, so it stays. `automatic`
/// also replaces Parsec's default, for moments when only this app can have set it.
pub unsafe fn recall(automatic: bool) {
    let Ok(want) = std::fs::read_to_string(settings::path(CHOICE)) else {
        return;
    };
    if saved().is_none() && !automatic {
        return;
    }
    let (screens, now) = choices();
    if now.is_some() {
        return;
    }
    let Some(s) = screens.iter().find(|s| s.path == want) else {
        return;
    };
    if let Some(id) = id_of(s.key) {
        let result = set(Some(&id));
        record(&format!("Remembered Parsec screen applied, {result:?}"));
    }
}
/// The virtual monitor came back to the desktop. Parsec went to another screen when it
/// left and does not look for it again by itself, although its setting still names it.
pub unsafe fn again() {
    let (screens, now) = choices();
    if screens
        .iter()
        .any(|s| Some(s.key) == now && s.path == "virtual")
    {
        let result = set(saved().as_deref());
        record(&format!(
            "Parsec sent back to the virtual monitor, {result:?}"
        ));
    }
}
/// Whether the user picked a screen here, so new connections should show it.
pub fn chosen() -> bool {
    settings::path(CHOICE).exists()
}
/// A client just connected. Parsec shows it the main screen, whatever its setting says,
/// and only acts when the setting changes. So clear it now and return the value for
/// `send`, which must wait until the host has noticed.
pub unsafe fn clear() -> Option<String> {
    let (screens, now) = choices();
    if !screens.iter().any(|s| Some(s.key) == now && !s.main) {
        return None;
    }
    let id = saved()?;
    let result = set(None);
    record(&format!(
        "Client connected, Parsec screen cleared, {result:?}"
    ));
    Some(id)
}
pub unsafe fn send(id: &str) {
    if saved().is_some() {
        return; // Somebody picked a screen meanwhile.
    }
    let known = outputs().iter().any(|o| o.1 == id);
    if known {
        let result = set(Some(id));
        record(&format!("Chosen Parsec screen sent, {result:?}"));
    } else {
        recall(true);
    }
}
/// The user picked a screen in the menu. The Windows main screen never changes.
pub unsafe fn choose(key: Option<privacy::Key>) {
    let id = key.map(|k| id_of(k));
    let result = match &id {
        Some(None) => Applied::Failed,
        other => set(other.as_ref().and_then(|v| v.as_deref())),
    };
    let mut kept = true;
    if result != Applied::Failed {
        let file = settings::path(CHOICE);
        let path =
            key.and_then(|k| Some(privacy::screens().into_iter().find(|s| s.key == k)?.path));
        kept = match path {
            Some(p) => {
                let _ = std::fs::create_dir_all(settings::path(""));
                std::fs::write(file, p).is_ok()
            }
            None => std::fs::remove_file(&file).is_ok() || !file.exists(),
        };
    }
    record(&format!(
        "Parsec screen chosen, {result:?}, remembered={kept}"
    ));
    match result {
        Applied::Now => (),
        Applied::NextStart => notify(Notice::ParsecRestart),
        Applied::Failed => notify(Notice::ParsecScreen),
    }
}
struct Before {
    raw: String,
    path: Option<String>,
}
thread_local! {static BEFORE:RefCell<Option<Before>>=const{RefCell::new(None)};}
/// Call before changing the layout: the IDs depend on it.
pub unsafe fn remember() {
    if BEFORE.with(|b| b.borrow().is_some()) {
        return;
    }
    if let Some(raw) = saved() {
        let (screens, now) = choices();
        let path = screens
            .into_iter()
            .find(|s| Some(s.key) == now)
            .map(|s| s.path);
        BEFORE.with(|b| b.replace(Some(Before { raw, path })));
    }
}
/// Screens off makes the virtual monitor the main one, so Parsec must follow it.
pub unsafe fn follow_main() {
    if BEFORE.with(|b| b.borrow().is_some()) && saved().is_some() {
        record(&format!("Parsec follows the main screen, {:?}", set(None)));
    }
}
/// Put the user's choice back once the layout is normal again.
pub unsafe fn back() {
    let Some(b) = BEFORE.with(|b| b.take()) else {
        return;
    };
    let want = b.path.as_ref().and_then(|p| {
        let s = privacy::screens().into_iter().find(|s| s.path == *p)?;
        id_of(s.key)
    });
    if want.is_none() && b.path.is_none() && saved().as_deref() == Some(&b.raw) {
        return; // It named no screen before either.
    }
    if saved() != want {
        record(&format!(
            "Parsec screen put back, {:?}",
            set(want.as_deref())
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FILE: &str = "[\n\t\"See {docs} \\\"host_output\\\"\",\n\t{\n\t\t\"a\": {\n\t\t\t\"value\": \"host_output\"\n\t\t},\n\t\t\"host_output\": {\n\t\t\t\"value\": \"1-2\"\n\t\t},\n\t\t\"z\": {\n\t\t\t\"value\": 3\n\t\t}\n\t}\n]";

    #[test]
    fn ids_match_the_ones_parsec_writes() {
        assert_eq!(id(78075, 0, 0, "Generic PnP Monitor"), "780750-2315383105");
        assert_eq!(id(78075, 0, 1, "Generic PnP Monitor"), "780750-4239277026");
    }
    #[test]
    fn listing_real_screens_is_safe() {
        for (device, id) in unsafe { outputs() } {
            assert!(!device.is_empty() && id.contains('-'));
        }
    }
    #[test]
    fn only_the_screen_entry_changes() {
        assert_eq!(value(FILE).as_deref(), Some("1-2"));
        let set = with_value(FILE, Some("9-9")).unwrap();
        assert_eq!(set, FILE.replace("1-2", "9-9"));
        let none = with_value(FILE, None).unwrap();
        assert_eq!(value(&none), None);
        assert!(none.contains("\"a\"") && none.contains("\"z\"") && !none.contains("1-2"));
        // Adding it again and removing it is a round trip.
        let again = with_value(&none, Some("1-2")).unwrap();
        assert_eq!(value(&again).as_deref(), Some("1-2"));
        assert_eq!(with_value(&again, None).unwrap(), none);
    }
    #[test]
    fn first_last_empty_and_damaged_files() {
        let last = "[\"x\",{\"a\": {\"value\": 1}, \"host_output\": {\"value\": \"1-2\"}}]";
        assert_eq!(
            with_value(last, None).unwrap(),
            "[\"x\",{\"a\": {\"value\": 1}}]"
        );
        let filled = with_value("[\"x\",{}]", Some("5-6")).unwrap();
        assert_eq!(value(&filled).as_deref(), Some("5-6"));
        assert!(!filled.contains(','.to_string().repeat(2).as_str()) && !filled.contains(",}"));
        for bad in ["", "[", "{\"host_output\": {\"value\": \"1", "\"open"] {
            assert_eq!(with_value(bad, Some("1-2")), None);
        }
    }
    #[test]
    #[ignore = "clears the Parsec screen and sends it again, as after a connection"]
    fn live_reconnect() {
        unsafe {
            let id = clear().expect("choose a screen that is not the main one first");
            std::thread::sleep(std::time::Duration::from_secs(5));
            send(&id);
            assert_eq!(saved(), Some(id));
        }
    }
    #[test]
    #[ignore = "switches the screen Parsec shows for a few seconds, needs two screens"]
    fn live_choice_round_trip() {
        unsafe {
            let before = saved();
            let (screens, now) = choices();
            println!("{:?} now {now:?}", outputs());
            // Set SCREEN to part of a name to pick one.
            let name = std::env::var("SCREEN").unwrap_or_default();
            let other = screens
                .iter()
                .find(|s| Some(s.key) != now && s.name.contains(&name))
                .unwrap();
            println!("choosing {}", other.name);
            assert_eq!(set(id_of(other.key).as_deref()), Applied::Now);
            std::thread::sleep(std::time::Duration::from_secs(8));
            assert_eq!(choices().1, Some(other.key));
            assert_eq!(set(before.as_deref()), Applied::Now);
            assert_eq!(saved(), before);
        }
    }
}
