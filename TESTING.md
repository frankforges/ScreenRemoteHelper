# Checks

## Automatic

```powershell
cargo fmt --check
.\build.ps1 -Offline
```

## With real hardware

These are ignored by default. Set `$env:RUSTFLAGS='-C target-feature=+crt-static'` first to reuse the build.

| Command after `cargo test --release --offline` | What it does |
| --- | --- |
| `real_host_records -- --ignored --nocapture` | Counts events in the local Parsec log. Fails without earlier sessions. |
| `startup_entry -- --ignored` | Adds and removes the Run entry. Refuses if one exists. |
| `live_upload -- --ignored --nocapture` | Sends a made-up report to the real service. For the maintainer. |
| `live_foreign_monitor -- --ignored` | Adds a virtual monitor for 25 seconds, like another app would. |

`ScreenRemoteHelper.exe --check` and `--test-driver` must exit with 0 when no other copy is running.

## Live checklist

`live_choice_round_trip -- --ignored --nocapture` switches the screen Parsec shows and back. It needs two screens and Parsec running. `live_main_screen -- --ignored` moves the main screen for two seconds. `live_download -- --ignored --nocapture` downloads and verifies the newest release.

Stay next to the PC. Note the layout, the main screen and the external brightness first.

1. **Screens off, then Restore.** Panel off, external monitors black and dimmer. Layout and brightness return exactly.
2. **Shortcut early.** Press Ctrl+Alt+Shift+F9 within a second of Screens off, and once with the tray menu open.
3. **Virtual monitor.** Add it, change its resolution, run Screens off and Restore: it stays. Remove it: the first layout returns.
   With it on, run `live_detach -- --ignored`: it comes back in about two seconds. Run it again within 30 seconds: it stays off, and the menu says so.
4. **Another app's virtual monitor.** Run `live_foreign_monitor`, use Screens off and Restore meanwhile, and repeat with Screens off still active when it ends.
5. **New rate.** Pick 90 or 120 Hz, once accepting and once declining the permission prompt.
6. **Auto over Parsec.** Turn it on, connect, work for 90 seconds, disconnect. Repeat with a quick reconnect. Try each Auto option alone, and check that nothing changes at the disconnect when both are off.
   With both off and a non-main screen chosen in the Parsec menu, disconnect and reconnect: the chosen screen appears within about 15 seconds.
7. **No driver.** Screens off shows the curtain and explains why.
8. **Crash.** End the process while the screens are off, start it again, and check that the brightness returns.
9. **Start with Windows.** Sign out and in, and look for the tray icon.
10. **Report a problem.** Check that no user or PC name appears. Send one and compare what arrives with the window.

11. **Two pointers.** Over Parsec, with the virtual monitor on and shown in Parsec. The other person stays at the PC.
    - Move, click and scroll at the same time, also with a touchpad. A local click ends a Parsec drag.
    - Type in Notepad at the PC while Parsec opens Notepad from the taskbar. The letters stay in the first one.
    - Press Ctrl+Alt+Shift+F9 and F12 from both sides. Use Screens off: Two pointers turns off first.
    - Disconnect: it turns off after about five seconds. End its process: the app says so and logs it.
    - Open **Report a problem** while it is on: the log ends with its current totals and contains no typed text.

Repeat on a laptop alone, a desktop with one and several monitors, mixed scaling and a dock.

In the log, separate the expected stream reset at each switch from resets during work. The app cannot see the client's picture, so look at both ends.
