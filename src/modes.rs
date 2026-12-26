//! Resolution and refresh rate of the virtual monitor. The preset table follows
//! the parsec-vdd specification. Other rates need a custom entry that the driver
//! reads from HKLM, which only an administrator can write.
use super::*;
use windows_sys::Win32::System::Registry::*;
const DRIVER_KEY: &str = "SOFTWARE\\Parsec\\vdd";
const SLOTS: u32 = 5;
pub const RATES: [u32; 5] = [30, 60, 90, 120, 144];
pub const WIDE: [(&str, u32, u32); 6] = [
    ("HD", 1366, 768),
    ("HD+", 1600, 900),
    ("Full HD", 1920, 1080),
    ("2K", 2560, 1440),
    ("3K", 3200, 1800),
    ("4K", 3840, 2160),
];
pub const TALL: [(&str, u32, u32); 5] = [
    ("HD", 1280, 800),
    ("HD+", 1680, 1050),
    ("Full HD+", 1920, 1200),
    ("2K+", 2560, 1600),
    ("3K+", 2880, 1800),
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub hz: u32,
}
impl Mode {
    /// What the driver itself starts with.
    pub const DEFAULT: Mode = Mode {
        w: 1920,
        h: 1080,
        hz: 60,
    };
    pub fn parse(s: &str) -> Option<Self> {
        let (w, rest) = s.trim().split_once('x')?;
        let (h, hz) = rest.split_once('@')?;
        let m = Mode {
            w: w.parse().ok()?,
            h: h.parse().ok()?,
            hz: hz.parse().ok()?,
        };
        m.offered().then_some(m)
    }
    pub fn text(&self) -> String {
        format!("{}x{}@{}", self.w, self.h, self.hz)
    }
    /// Only sizes and rates from the menu are ever stored or sent to the driver.
    fn offered(&self) -> bool {
        RATES.contains(&self.hz)
            && WIDE
                .iter()
                .chain(&TALL)
                .any(|r| (r.1, r.2) == (self.w, self.h))
    }
    fn preset(&self) -> bool {
        match (self.w, self.h) {
            (2880, 1800) => self.hz == 60,
            (1920, 1200) | (1680, 1050) | (1600, 900) | (1366, 768) | (1280, 800) => {
                matches!(self.hz, 60 | 144)
            }
            _ => matches!(self.hz, 30 | 60 | 144),
        }
    }
    pub fn needs_setup(&self) -> bool {
        !self.preset() && !self.is_custom()
    }
    /// Listed in the registry. A monitor that is already connected may not know it.
    pub fn is_custom(&self) -> bool {
        custom().contains(&Some(*self))
    }
}
pub fn preference() -> Mode {
    std::fs::read_to_string(settings::path(settings::MODE))
        .ok()
        .and_then(|s| Mode::parse(&s))
        .unwrap_or(Mode::DEFAULT)
}
pub fn save(m: Mode) -> bool {
    let p = settings::path(settings::MODE);
    std::fs::create_dir_all(p.parent().unwrap()).is_ok() && std::fs::write(p, m.text()).is_ok()
}
/// The closest mode the driver offers: same size and rate, or the same size at
/// the highest rate below the request. None keeps whatever Windows chose.
pub fn pick(available: &[Mode], want: Mode) -> Option<Mode> {
    let same = || {
        available
            .iter()
            .copied()
            .filter(|m| (m.w, m.h) == (want.w, want.h))
    };
    same()
        .filter(|m| m.hz <= want.hz)
        .max_by_key(|m| m.hz)
        .or_else(|| same().min_by_key(|m| m.hz))
}

fn number(slot: u32, name: *const u16) -> Option<u32> {
    let (mut v, mut n) = (0u32, 4u32);
    let ok = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(&format!("{DRIVER_KEY}\\{slot}")).as_ptr(),
            name,
            RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
            null_mut(),
            (&mut v as *mut u32).cast(),
            &mut n,
        ) == 0
    };
    ok.then_some(v)
}
/// Custom entries by slot. A slot with any value counts as used.
fn custom() -> [Option<Mode>; SLOTS as usize] {
    std::array::from_fn(|i| {
        let get = |name| number(i as u32, name);
        let (w, h, hz) = (get(w!("width")), get(w!("height")), get(w!("hz")));
        (w.is_some() || h.is_some() || hz.is_some()).then(|| Mode {
            w: w.unwrap_or(0),
            h: h.unwrap_or(0),
            hz: hz.unwrap_or(0),
        })
    })
}
fn slot_for(used: &[Option<Mode>], m: Mode) -> Option<usize> {
    used.iter()
        .position(|s| *s == Some(m))
        .or_else(|| used.iter().position(|s| s.is_none()))
}
/// Runs in the elevated helper. Never replaces an entry made by someone else.
pub fn register(arg: &str) -> bool {
    let Some(m) = Mode::parse(arg) else {
        return false;
    };
    let used = custom();
    let Some(slot) = slot_for(&used, m) else {
        record("All five custom driver modes are in use");
        return false;
    };
    if used[slot].is_some() {
        return true;
    }
    let key = wide(&format!("{DRIVER_KEY}\\{slot}"));
    let ok = [(w!("width"), m.w), (w!("height"), m.h), (w!("hz"), m.hz)]
        .iter()
        .all(|(name, v)| unsafe {
            RegSetKeyValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                *name,
                REG_DWORD,
                (v as *const u32).cast(),
                4,
            ) == 0
        });
    record(&format!("Custom driver mode {} saved={ok}", m.text()));
    ok
}
/// Ask Windows for permission and run only the registry step as administrator.
pub fn request_setup(m: Mode) {
    std::thread::spawn(move || unsafe {
        use windows_sys::Win32::System::Threading::*;
        let Some(exe) = std::env::current_exe().ok() else {
            return;
        };
        let file = wide(&exe.to_string_lossy());
        let args = wide(&format!("--add-mode {}", m.text()));
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as _,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: file.as_ptr(),
            lpParameters: args.as_ptr(),
            ..Default::default()
        };
        let mut code = 1;
        if ShellExecuteExW(&mut info) != 0 && !info.hProcess.is_null() {
            if WaitForSingleObject(info.hProcess, 30000) == WAIT_OBJECT_0 {
                GetExitCodeProcess(info.hProcess, &mut code);
            }
            CloseHandle(info.hProcess);
        }
        if code == 0 {
            if !save(m) {
                record("Cannot save the virtual monitor mode");
            } else if engine::view().active {
                engine::post(engine::Cmd::ApplyMode);
            } else {
                notify(Notice::ModeAdded);
            }
        } else {
            notify(Notice::ModeNotAdded);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(w: u32, h: u32, hz: u32) -> Mode {
        Mode { w, h, hz }
    }
    #[test]
    fn stored_modes_round_trip_and_reject_anything_else() {
        for (_, w, h) in WIDE.iter().chain(&TALL) {
            for hz in RATES {
                assert_eq!(Mode::parse(&m(*w, *h, hz).text()), Some(m(*w, *h, hz)));
            }
            assert!(m(*w, *h, 60).preset());
        }
        for bad in ["", "1920x1080", "1920x1080@61", "1x1@60", "axb@c"] {
            assert_eq!(Mode::parse(bad), None);
        }
        assert!(WIDE.iter().all(|r| (r.1 * 9).abs_diff(r.2 * 16) <= 16));
        assert!(TALL.iter().all(|r| r.1 * 10 == r.2 * 16));
    }
    #[test]
    fn unsupported_rates_fall_back_on_the_same_size() {
        let have = [m(1920, 1080, 30), m(1920, 1080, 60), m(1920, 1080, 144)];
        assert_eq!(pick(&have, m(1920, 1080, 90)), Some(have[1]));
        assert_eq!(pick(&have, m(1920, 1080, 144)), Some(have[2]));
        assert_eq!(pick(&have[1..], m(1920, 1080, 30)), Some(have[1]));
        assert_eq!(pick(&have, m(3200, 1800, 60)), None);
    }
    #[test]
    fn custom_entries_never_replace_others() {
        let a = m(1920, 1080, 90);
        let b = m(2560, 1440, 120);
        assert_eq!(slot_for(&[Some(b), None, Some(a)], a), Some(2));
        assert_eq!(slot_for(&[Some(b), None], a), Some(1));
        assert_eq!(slot_for(&[Some(b), Some(b)], a), None);
    }
}
