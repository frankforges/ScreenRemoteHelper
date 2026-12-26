//! Per-user preferences. Files under %LOCALAPPDATA%\ScreenRemoteHelper plus the
//! current-user Run entry, which only exists after an explicit opt-in.
use super::*;
use std::path::Path;
use windows_sys::Win32::System::Registry::*;
pub const AUTO: &str = "auto-parsec";
/// Follows AUTO until the user chooses.
pub const AUTO_END: &str = "auto-parsec-end";
pub const DIM: &str = "dim-external";
pub const MODE: &str = "virtual-mode";
const RUN: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn path(name: &str) -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ScreenRemoteHelper")
        .join(name)
}
/// Missing or unknown content means `default`, so a damaged file never opts in.
pub fn read(path: &Path, default: bool) -> bool {
    match std::fs::read(path).as_deref() {
        Ok(b"enabled") => true,
        Ok(b"disabled") => false,
        _ => default,
    }
}
pub fn save(path: &Path, enabled: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(path, if enabled { "enabled" } else { "disabled" })
}
pub fn dimming() -> bool {
    read(&path(DIM), true)
}
fn command() -> Option<Vec<u16>> {
    let exe = std::env::current_exe().ok()?;
    Some(wide(&format!("\"{}\"", exe.to_str()?)))
}
/// True only when the entry points at this executable.
pub fn starts_with_windows() -> bool {
    let Some(want) = command() else { return false };
    let mut buf = [0u16; 1024];
    let mut bytes = size_of::<[u16; 1024]>() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            RRF_RT_REG_SZ,
            null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        ) == 0
    };
    ok && String::from_utf16_lossy(&buf[..bytes as usize / 2])
        .eq_ignore_ascii_case(&String::from_utf16_lossy(&want))
}
pub fn start_with_windows(enabled: bool) -> bool {
    unsafe {
        if !enabled {
            return RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME) == 0;
        }
        let Some(cmd) = command() else { return false };
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN,
            NAME,
            REG_SZ,
            cmd.as_ptr().cast(),
            (cmd.len() * 2) as u32,
        ) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preferences_need_explicit_values() {
        let p = std::env::temp_dir().join(format!("srh-pref-{}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        assert!(!read(&p, false));
        assert!(read(&p, true));
        save(&p, true).unwrap();
        assert!(read(&p, false));
        save(&p, false).unwrap();
        assert!(!read(&p, true));
        std::fs::write(&p, b"").unwrap();
        assert!(!read(&p, false));
        std::fs::remove_file(p).unwrap();
    }
    #[test]
    #[ignore = "briefly adds and removes the real startup entry"]
    fn startup_entry_round_trip() {
        let mut bytes = 0;
        let exists = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                RRF_RT_ANY,
                null_mut(),
                null_mut(),
                &mut bytes,
            )
        } == 0;
        assert!(!exists, "refusing to touch an existing startup entry");
        assert!(start_with_windows(true));
        let on = starts_with_windows();
        assert!(start_with_windows(false));
        assert!(on && !starts_with_windows());
    }
}
