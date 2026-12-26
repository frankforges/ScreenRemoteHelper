//! Shortcuts live on a thread that never opens a menu or dialog. Those run their
//! own message loops and would swallow the recovery shortcut.
use super::*;
use std::sync::{atomic::AtomicBool, mpsc};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
const MODS: u32 = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
const KEYS: [(i32, u16, engine::Cmd); 3] = [
    (43, VK_F9, engine::Cmd::Restore),
    (44, VK_F10, engine::Cmd::Keep),
    (45, VK_F8, engine::Cmd::ScreensOff),
];
static RECOVERY: AtomicBool = AtomicBool::new(false);

/// Nothing may hide the desktop unless the recovery shortcut is ours.
pub fn recovery_ready() -> bool {
    RECOVERY.load(Ordering::SeqCst)
}
pub fn start() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || unsafe {
        for (id, key, cmd) in KEYS {
            let ok = RegisterHotKey(null_mut(), id, MODS, key as u32) != 0;
            if cmd == engine::Cmd::Restore {
                RECOVERY.store(ok, Ordering::SeqCst);
            }
            if !ok {
                record(&format!("Shortcut unavailable: {cmd:?}"));
            }
        }
        let _ = tx.send(());
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_HOTKEY {
                if let Some((_, _, cmd)) = KEYS.iter().find(|k| k.0 as usize == msg.wParam) {
                    engine::post(*cmd);
                    record(&format!("Shortcut pressed: {cmd:?}"));
                }
            }
        }
    });
    let _ = rx.recv();
}
/// Self-check only: claims and releases each shortcut on the calling thread.
pub unsafe fn available() -> bool {
    KEYS.iter().all(|(id, key, _)| {
        RegisterHotKey(null_mut(), *id, MODS, *key as u32) != 0
            && UnregisterHotKey(null_mut(), *id) != 0
    })
}
