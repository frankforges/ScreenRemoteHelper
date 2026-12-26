//! Updates from this project's GitHub releases. Nothing is requested until the user
//! presses Check now or turns the daily check on. A download must match the release's
//! SHA-256 and start correctly before it replaces this file.
use super::*;
use report::Handle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::{Networking::WinHttp::*, Security::Cryptography::*};

pub const MESSAGE: u32 = WM_APP + 30;
pub const TIMER: usize = 61;
const REPO: &str = "frankforges/ScreenRemoteHelper";
const FILE: &str = "ScreenRemoteHelper.exe";
const CHECK: &str = "update-check";
const INSTALL: &str = "update-install";
const LAST: &str = "update-last";
const DAY: u64 = 24 * 60 * 60;
type Version = (u32, u32, u32);

#[derive(Default)]
struct State {
    busy: bool,
    /// The user is waiting for an answer, so say something even if there is no news.
    asked: bool,
    found: Option<Version>,
    ready: bool,
    error: Option<String>,
}
static STATE: Mutex<State> = Mutex::new(State {
    busy: false,
    asked: false,
    found: None,
    ready: false,
    error: None,
});
fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(&mut STATE.lock().unwrap_or_else(|e| e.into_inner()))
}
fn parse(tag: &str) -> Option<Version> {
    let mut parts = tag.strip_prefix('v')?.split('.');
    let mut next = || {
        let p = parts.next()?;
        p.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| p.parse().ok())?
    };
    let v = (next()?, next()?, next()?);
    parts.next().is_none().then_some(v)
}
fn current() -> Version {
    parse(concat!("v", env!("CARGO_PKG_VERSION"))).unwrap_or_default()
}
fn show(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}
/// Newest version in GitHub's release list. Quotes inside release notes are escaped,
/// so only real fields match.
fn newest(json: &str) -> Option<Version> {
    json.split("\"tag_name\"")
        .skip(1)
        .filter_map(|s| {
            let s = s.trim_start().strip_prefix(':')?.trim_start();
            parse(s.strip_prefix('"')?.split('"').next()?)
        })
        .max()
}
fn listed_hash(sums: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, name) = l.trim_start_matches('\u{feff}').split_once(' ')?;
        let good = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
        (good && name.trim() == FILE).then(|| hash.to_ascii_lowercase())
    })
}
unsafe fn sha256(data: &[u8]) -> Option<String> {
    let mut out = [0u8; 32];
    let len = u32::try_from(data.len()).ok()?;
    let status = BCryptHash(
        BCRYPT_SHA256_ALG_HANDLE,
        null(),
        0,
        data.as_ptr(),
        len,
        out.as_mut_ptr(),
        32,
    );
    (status == 0).then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}
unsafe fn get(host: &str, path: &str, limit: usize) -> Result<Vec<u8>, String> {
    let fail = || format!("Could not reach GitHub (Windows error {})", GetLastError());
    let session = Handle(WinHttpOpen(
        w!("ScreenRemoteHelper"),
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        null(),
        null(),
        0,
    ));
    if session.0.is_null() {
        return Err(fail());
    }
    WinHttpSetTimeouts(session.0, 10000, 10000, 15000, 30000);
    let connection = Handle(WinHttpConnect(session.0, wide(host).as_ptr(), 443, 0));
    if connection.0.is_null() {
        return Err(fail());
    }
    let request = Handle(WinHttpOpenRequest(
        connection.0,
        w!("GET"),
        wide(path).as_ptr(),
        null(),
        null(),
        null(),
        WINHTTP_FLAG_SECURE,
    ));
    if request.0.is_null()
        || WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
        || WinHttpReceiveResponse(request.0, null_mut()) == 0
    {
        return Err(fail());
    }
    let (mut status, mut n) = (0u32, 4u32);
    WinHttpQueryHeaders(
        request.0,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        null(),
        (&mut status as *mut u32).cast(),
        &mut n,
        null_mut(),
    );
    if status != 200 {
        return Err(format!("GitHub answered with code {status}"));
    }
    let mut data = vec![];
    let mut chunk = vec![0u8; 65536];
    loop {
        let mut got = 0;
        if WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), 65536, &mut got) == 0 {
            return Err(fail());
        }
        if got == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&chunk[..got as usize]);
        if data.len() > limit {
            return Err("GitHub sent more data than expected".into());
        }
    }
}
unsafe fn latest() -> Result<Version, String> {
    let list = get(
        "api.github.com",
        &format!("/repos/{REPO}/releases?per_page=20"),
        4 << 20,
    )?;
    newest(&String::from_utf8_lossy(&list)).ok_or_else(|| "GitHub lists no release".into())
}
unsafe fn download(v: Version) -> Result<Vec<u8>, String> {
    let file = |name: &str, limit| {
        get(
            "github.com",
            &format!("/{REPO}/releases/download/v{}/{name}", show(v)),
            limit,
        )
    };
    let sums = file("SHA256SUMS.txt", 65536)?;
    let want =
        listed_hash(&String::from_utf8_lossy(&sums)).ok_or("The release has no valid checksum")?;
    let exe = file(FILE, 64 << 20)?;
    if sha256(&exe).as_deref() != Some(&want) {
        return Err("The download does not match its checksum, so it was discarded".into());
    }
    Ok(exe)
}
/// `name.exe` becomes `name.<tag>.exe`, in the same folder so a rename is enough.
fn beside(exe: &Path, tag: &str) -> PathBuf {
    exe.with_extension(format!("{tag}.exe"))
}
/// Windows allows renaming a running program, but not overwriting it.
fn swap(exe: &Path) -> std::io::Result<()> {
    let (old, new) = (beside(exe, "old"), beside(exe, "new"));
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old)?;
    std::fs::rename(&new, exe).inspect_err(|_| {
        let _ = std::fs::rename(&old, exe);
    })
}
fn starts(exe: &Path) -> bool {
    let Ok(mut child) = std::process::Command::new(exe).arg("--probe").spawn() else {
        return false;
    };
    for _ in 0..100 {
        match child.try_wait() {
            Ok(Some(code)) => return code.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
    false
}
unsafe fn prepare(v: Version) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let data = download(v)?;
    let new = beside(&exe, "new");
    std::fs::write(&new, data)
        .map_err(|e| format!("Cannot write in the folder of this program ({e})"))?;
    if !starts(&new) {
        let _ = std::fs::remove_file(&new);
        return Err("The new version did not start correctly, so it was discarded".into());
    }
    Ok(())
}
fn work(job: impl FnOnce() -> Result<(), String> + Send + 'static) {
    if state(|s| std::mem::replace(&mut s.busy, true)) {
        return;
    }
    std::thread::spawn(move || {
        let result = job();
        if let Err(e) = &result {
            record(&format!("Update: {e}"));
        }
        state(|s| {
            s.error = result.err();
            s.busy = false;
        });
        unsafe { PostMessageW(WINDOW.load(Ordering::SeqCst) as HWND, MESSAGE, 0, 0) };
    });
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
fn check(asked: bool) {
    state(|s| s.asked |= asked);
    work(|| {
        let _ = std::fs::create_dir_all(settings::path("").as_path());
        let _ = std::fs::write(settings::path(LAST), now().to_string());
        let v = unsafe { latest()? };
        record(&format!("Update check: newest is {}", show(v)));
        state(|s| s.found = (v > current()).then_some(v));
        Ok(())
    });
}
fn install(v: Version, asked: bool) {
    state(|s| s.asked |= asked);
    record(&format!("Update to {} requested", show(v)));
    work(move || {
        unsafe { prepare(v)? };
        state(|s| s.ready = true);
        Ok(())
    });
}
fn option(name: &str) -> bool {
    settings::read(&settings::path(name), false)
}
fn due() -> bool {
    let last = std::fs::read_to_string(settings::path(LAST))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    // A clock that moved back must not stop the checks.
    now().abs_diff(last) >= DAY
}
/// A restart now would not take a screen away from anyone.
fn idle() -> bool {
    let v = engine::view();
    !v.active && !v.virtual_on && !engine::busy() && !pointers::running()
}
/// Finish pending work from the last update and start the timer.
pub unsafe fn start(h: HWND) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(beside(&exe, "old"));
        let _ = std::fs::remove_file(beside(&exe, "new"));
    }
    SetTimer(h, TIMER, 60_000, None);
}
pub unsafe fn tick() {
    if state(|s| s.busy) || !option(CHECK) {
        return;
    }
    match state(|s| s.found) {
        Some(v) if option(INSTALL) && idle() && state(|s| s.error.is_none()) => install(v, false),
        _ if due() => check(false),
        _ => (),
    }
}
pub unsafe fn menu() -> HMENU {
    let m = CreatePopupMenu();
    let (busy, found) = state(|s| (s.busy, s.found));
    if let Some(v) = found {
        AppendMenuW(
            m,
            if busy { MF_GRAYED } else { MF_STRING },
            24,
            wide(&format!("Install version {}...", show(v))).as_ptr(),
        );
        AppendMenuW(m, MF_SEPARATOR, 0, null());
    }
    let text = if busy {
        w!("Working...")
    } else {
        w!("Check now")
    };
    AppendMenuW(m, if busy { MF_GRAYED } else { MF_STRING }, 21, text);
    AppendMenuW(m, checked(option(CHECK)), 22, w!("Check every day"));
    let auto = if option(CHECK) {
        checked(option(INSTALL))
    } else {
        MF_GRAYED
    };
    AppendMenuW(m, auto, 23, w!("Install updates automatically"));
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    AppendMenuW(
        m,
        MF_GRAYED,
        0,
        wide(&format!("This is version {}", show(current()))).as_ptr(),
    );
    m
}
pub fn title() -> String {
    match state(|s| s.found) {
        Some(v) => format!("Updates ({} available)", show(v)),
        None => "Updates".into(),
    }
}
pub unsafe fn command(h: HWND, id: i32) {
    match id {
        21 => check(true),
        22 | 23 => {
            let name = if id == 22 { CHECK } else { INSTALL };
            let on = !option(name);
            let ok = settings::save(&settings::path(name), on).is_ok();
            record(&format!("{name}={on} saved={ok}"));
            if !ok {
                MessageBoxW(
                    h,
                    w!("Could not save the update setting."),
                    NAME,
                    MB_ICONERROR,
                );
            } else if on {
                tick();
            }
        }
        _ => offer(h),
    }
}
unsafe fn offer(h: HWND) {
    let Some(v) = state(|s| s.found) else { return };
    let effect = if idle() {
        ""
    } else {
        "\n\nThe virtual monitor or Screens off is in use. Updating restores your screens and removes the virtual monitor first."
    };
    let text = format!(
        "Version {} is available. You have {}.\n\nInstall it now? The app downloads it from GitHub, checks it and restarts.{effect}",
        show(v),
        show(current())
    );
    if MessageBoxW(h, wide(&text).as_ptr(), NAME, MB_YESNO | MB_ICONINFORMATION) == IDYES {
        install(v, true);
    }
}
/// A background job ended. Runs on the tray thread.
pub unsafe fn finished(h: HWND) {
    let (asked, found, ready, error) = state(|s| {
        (
            std::mem::take(&mut s.asked),
            s.found,
            s.ready,
            s.error.clone(),
        )
    });
    if ready {
        if !asked && !idle() {
            // The user started something meanwhile. The timer tries again later.
            state(|s| s.ready = false);
            return;
        }
        let done = std::env::current_exe().and_then(|exe| swap(&exe).map(|_| exe));
        match done {
            Ok(exe) => {
                record("Update installed, restarting");
                *RESTART_AS.lock().unwrap_or_else(|e| e.into_inner()) = Some(exe);
                DestroyWindow(h);
            }
            Err(e) => {
                state(|s| {
                    s.ready = false;
                    s.error = Some(e.to_string());
                });
                record(&format!("Update could not replace the file: {e}"));
                problem(
                    h,
                    &format!("The new version could not replace this file ({e})"),
                );
            }
        }
    } else if let Some(e) = error {
        if asked {
            problem(h, &e);
        }
    } else if !asked {
        // The menu shows it. A window could interrupt remote work.
    } else if found.is_some() {
        offer(h);
    } else {
        let text = format!("You have the newest version, {}.", show(current()));
        MessageBoxW(h, wide(&text).as_ptr(), NAME, MB_ICONINFORMATION);
    }
}
unsafe fn problem(h: HWND, what: &str) {
    let text = format!("{what}.\n\nNothing was changed. Open the download page instead?");
    if MessageBoxW(h, wide(&text).as_ptr(), NAME, MB_YESNO | MB_ICONWARNING) == IDYES {
        ShellExecuteW(
            null_mut(),
            w!("open"),
            wide(&format!("https://github.com/{REPO}/releases")).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}
static RESTART_AS: Mutex<Option<PathBuf>> = Mutex::new(None);
/// Last step before this process ends, once the screens and shortcuts are released.
pub fn relaunch() {
    let Some(exe) = RESTART_AS.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let run = || {
        std::process::Command::new(&exe)
            .args(["--after", &std::process::id().to_string()])
            .creation_flags(0x0000_0008) // DETACHED_PROCESS
            .spawn()
    };
    if let Err(e) = run() {
        record(&format!(
            "New version did not start, going back to the old one: {e}"
        ));
        let old = beside(&exe, "old");
        if std::fs::remove_file(&exe).is_ok() && std::fs::rename(old, &exe).is_ok() {
            let _ = run();
        }
    }
}
/// Started by the previous version: wait until it has released everything.
pub unsafe fn wait_for(pid: u32) {
    use windows_sys::Win32::System::Threading::*;
    let p = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
    if !p.is_null() {
        WaitForSingleObject(p, 20_000);
        CloseHandle(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_plain_versions_count_and_they_compare_as_numbers() {
        assert_eq!(parse("v0.9.10"), Some((0, 9, 10)));
        assert!(parse("v0.10.0") > parse("v0.9.10"));
        for bad in [
            "0.9.1",
            "v1.2",
            "v1.2.3.4",
            "v1.2.3-beta",
            "v1..3",
            "v1.+2.3",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert!(current() > (0, 0, 0));
    }
    #[test]
    fn newest_release_ignores_text_in_the_notes() {
        let json = r#"[{"tag_name":"v0.9.1","body":"\"tag_name\":\"v9.9.9\""},{"tag_name": "v0.10.0"},{"tag_name":"nightly"}]"#;
        assert_eq!(newest(json), Some((0, 10, 0)));
        assert_eq!(newest("[]"), None);
    }
    #[test]
    fn checksums() {
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(unsafe { sha256(b"abc") }.as_deref(), Some(abc));
        let line = format!("{}  {FILE}\r\n", abc.to_uppercase());
        assert_eq!(listed_hash(&line).as_deref(), Some(abc));
        assert_eq!(listed_hash(&format!("{abc}  Other.exe")), None);
        assert_eq!(listed_hash(&format!("1234  {FILE}")), None);
    }
    #[test]
    fn replacing_the_file_keeps_the_old_one_and_undoes_a_failure() {
        let dir = std::env::temp_dir().join(format!("srh-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("App.exe");
        std::fs::write(&exe, "1").unwrap();
        assert!(swap(&exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"1");
        std::fs::write(beside(&exe, "new"), "2").unwrap();
        swap(&exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"2");
        assert_eq!(std::fs::read(beside(&exe, "old")).unwrap(), b"1");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    #[ignore = "downloads the newest published release from GitHub"]
    fn live_download_is_verified() {
        unsafe {
            let v = latest().unwrap();
            let exe = download(v).unwrap();
            println!("{} with {} bytes", show(v), exe.len());
            assert!(exe.starts_with(b"MZ"));
            assert!(get(
                "github.com",
                &format!("/{REPO}/releases/download/v0.0.0/x"),
                10
            )
            .is_err());
        }
    }
}
