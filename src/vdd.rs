// Driver protocol reference: nomi-san/parsec-vdd, core/parsec-vdd.h (MIT).
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    sync::mpsc,
    thread,
    time::Duration,
};
use windows_sys::{
    core::GUID,
    Win32::{
        Devices::DeviceAndDriverInstallation::CM_Get_Device_Interface_ListW,
        System::IO::DeviceIoControl,
    },
};
const ID: GUID = GUID::from_u128(0x00b41627_04c4_429e_a26e_0265cf50c8fa);
fn open() -> Option<File> {
    let mut path = [0u16; 4096];
    if unsafe {
        CM_Get_Device_Interface_ListW(&ID, std::ptr::null(), path.as_mut_ptr(), path.len() as _, 0)
    } != 0
    {
        return None;
    }
    let len = path.iter().position(|&v| v == 0)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(OsString::from_wide(&path[..len]))
        .ok()
}
fn command(f: &File, code: u32, id: u16) -> Option<u32> {
    let mut input = [0u8; 32];
    input[..2].copy_from_slice(&id.to_be_bytes());
    let mut out = 0u32;
    let mut bytes = 0;
    let ok = unsafe {
        DeviceIoControl(
            f.as_raw_handle(),
            code,
            input.as_ptr().cast(),
            32,
            (&mut out as *mut u32).cast(),
            4,
            &mut bytes,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || (code == 0x22e004 && bytes != 4) {
        None
    } else {
        Some(out)
    }
}
pub fn version() -> Option<u32> {
    command(&open()?, 0x22e010, 0)
}
pub struct Display(mpsc::Sender<()>, Option<thread::JoinHandle<()>>);
impl Display {
    pub fn alive(&self) -> bool {
        self.1.as_ref().is_some_and(|j| !j.is_finished())
    }
    pub fn connect() -> Option<Self> {
        let f = open()?;
        let (tx, rx) = mpsc::channel();
        let (ready, wait) = mpsc::channel();
        let job = thread::Builder::new()
            .spawn(move || {
                use windows_sys::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                };
                unsafe {
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
                let Some(id) = command(&f, 0x22e004, 0).filter(|i| *i < 16) else {
                    return;
                };
                let _ = ready.send(());
                let mut failures = 0;
                let mut last = std::time::Instant::now();
                loop {
                    if command(&f, 0x22a00c, 0).is_some() {
                        failures = 0;
                    } else {
                        failures += 1;
                        if failures == 1 {
                            super::record("Driver heartbeat failed, retrying");
                        }
                        if failures >= 8 {
                            super::record("Driver heartbeat lost");
                            break;
                        }
                    }
                    let elapsed = last.elapsed().as_millis();
                    last = std::time::Instant::now();
                    if elapsed > 100 {
                        super::record(&format!("Driver heartbeat gap {elapsed}ms"));
                    }
                    if !matches!(
                        rx.recv_timeout(Duration::from_millis(if failures > 0 { 5 } else { 15 })),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
                let removed = command(&f, 0x22a008, id as u16).is_some();
                super::record(&format!("Monitor removal success={removed}"));
                command(&f, 0x22a00c, 0);
            })
            .ok()?;
        // The driver takes about three seconds when a monitor was just removed.
        wait.recv_timeout(Duration::from_secs(8)).ok()?;
        super::record("Virtual monitor created");
        Some(Self(tx, Some(job)))
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.0.send(());
        if let Some(j) = self.1.take() {
            let _ = j.join();
        }
    }
}

#[test]
#[ignore = "adds a real virtual monitor for 25 seconds, like another app would"]
fn live_foreign_monitor() {
    let d = Display::connect().expect("driver");
    thread::sleep(Duration::from_secs(25));
    assert!(d.alive());
}
