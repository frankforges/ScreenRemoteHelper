# Design

## Why it works this way

- **Not monitor standby.** Remote input wakes monitors from standby, and on one test laptop that also locked the session. The app never sends power or lock commands.
- **A virtual monitor instead of only a curtain.** A curtain excluded from capture hides the screens but leaves them powered. Removing a laptop panel from the desktop turns it off. The curtain remains as the fallback.
- **External monitors stay connected.** On a test laptop with a Thunderbolt dock, disconnecting the external monitor made the dock re-enumerate it every 25 to 40 seconds, and Parsec's capture reset each time. A black picture avoids that. DDC/CI brightness 0 then saves some power. DDC/CI power commands were accepted by that monitor but did nothing.

## Threads

- `src/main.rs`: tray, menu, dialogs and local log. It never changes displays.
- `src/engine.rs`: one thread for every display change, its timers and display events. The tray posts commands and reads a published status. A restore request raises a flag that stops a running activation. DPI awareness and power requests are per thread, so both are set here.
- `src/hotkeys.rs`: shortcuts, on a thread that never opens a menu or dialog, because those message loops swallow thread hotkeys. No mode starts unless F9 is registered.
- `src/brightness.rs`: DDC/CI brightness. Originals are saved to disk before the first write and retried at the next start or restore.
- `src/vdd.rs`: holds a virtual monitor of the Parsec adapter. A thread keeps the heartbeat, and dropping the value removes the monitor.
- `src/pointers`: two pointers, in a second process.
- `src/report.rs`: the report window and its upload, each on its own thread.

## Display code

- `src/privacy.rs` reads, applies and restores Windows display paths, and owns the curtain. No mode saves a dark layout on purpose.
- `src/compat.rs` holds the policies: Adaptive (Screens off and Auto), Black and Virtual. The virtual monitor becomes the main screen at the origin, with black outputs in a strip to its right. Miracast and other indirect outputs are excluded. On a desktop, two dropouts of a disconnected monitor within 90 seconds, not counting the first 12, switch it to a black picture.
- `src/extra.rs` holds the virtual monitor the user adds beside the real screens. A session borrows it and gives it back. One created by Parsec or another app is used but never removed. If it disappears during a session, the app creates its own, and Restore leaves only the physical screens.
- Windows cannot identify a monitor that is gone, so the physical-only layout is computed when a session starts.
- Windows remembers the last layout used with a virtual monitor, even a temporary one. Before removing its monitor, the app saves a normal extended layout, so that one added later by Parsec does not turn the panel off.

## Resolution and refresh rate

`src/modes.rs` holds the menu, the driver's preset modes and the custom ones under `HKLM\SOFTWARE\Parsec\vdd`. Only the `--add-mode` helper writes there, after a Windows permission prompt, and it accepts only values from the menu. The driver reads custom modes when a monitor connects, so a new rate reconnects it. Parsec appears to rewrite some of the five slots itself, so the menu checks them every time.

The saved choice is applied when a session starts or the user changes it, never to fight a change Parsec makes during a session.

`src/capture.rs` picks the screen Parsec streams. Parsec shows the main screen unless `host_output` in its `config.json` names another one, as `<adapter LUID low><high>-<djb2 of "[n] monitor description">` with the 1-based DXGI output index. This format is undocumented and was checked against Parsec 150-105c. A running Parsec ignores edits, but its interface process (a `parsecd` started by the host's `parsecd`) sends the settings to the host when it starts, and the host restarts it if it closes. So the app writes the value and closes only that process. The IDs depend on the layout, so the app reads the choice before changing it and calculates the ID again afterwards. The lasting choice is the monitor's device path in `parsec-screen`. An earlier version moved the Windows main screen to steer Parsec. Now that is a separate choice under Advanced, never a side effect.

## Updates

`src/update.rs` lists the GitHub releases, takes the highest `vX.Y.Z` (pre-releases included, because every 0.x is one), checks the SHA-256, runs the new file with `--probe`, renames the running file to `.old.exe` and starts the new one with `--after <pid>`, which waits for this process to end. The old file is deleted at the next start.

## Virtual monitor state

A driver connection does not mean that the monitor is on the desktop. When a client leaves, the monitor can drop out of the Windows layout while the driver still holds it, most likely because Parsec puts an older layout back. So the menu reads the desktop, and `extra::watch` checks two seconds after a display change and puts the monitor back once per 30 seconds. Parsec moves to another screen meanwhile and only reads `host_output` when its interface starts, so `capture::again` restarts the interface afterwards. That is not enough for the next session: every new connection starts on the main screen, and the host only acts when the value it receives changes. So while a screen is chosen, `auto::arrivals` reads the host log. It clears the setting at the first picture (`encode_y`), and sends the screen when the host reopens its capture (`dxgi`), about 2.5 seconds later. A second change sent before that line is lost. Fixed waits cover missing lines. Something, most likely Parsec adapting to the client, can also give the monitor a temporary size that Windows never saves. `extra::keep_size` sets the tray size again, up to three times a minute.

## Auto

`src/auto.rs` has two options, one for each end of a session. It acts only on new lines of Parsec's host log, and reads the last 4 MB once to know who is already connected. Peer IDs stay in memory. Overlapping peers are tracked separately, and a five-second grace period covers quick reconnects. Missing logs or FPS alone never cause a restore. Auto on connection never takes over a manual session. Auto on disconnection does end one, because that is what the user turned on.

Two capture losses within 45 seconds, after the first 12, cause one attempt per session to cover the remaining outputs. "Stable" needs three positive FPS reports, one within the last 12 seconds.

## Two pointers

`src/pointers` runs as a second process of the same file (`--two-pointers <pid>`), so a failure cannot take the display code with it. It ends with the first process, and the engine thread starts, watches and stops it. `rules.rs` decides without calling Windows and holds most tests. `mod.rs` has the hooks. `arrow.rs` draws the second pointer.

- Injected input is the remote person, hardware input the local one. Windows has one real pointer, so the other one is a drawn window. Events are never sent from inside a hook.
- Local input always takes the real pointer. Remote moves take it after one second of local rest. Remote scrolling is posted to the window under that pointer.
- Typing goes to an inactive window as `WM_CHAR` if its class is known to accept that. Otherwise people take turns.
- Two-finger touchpad scrolling makes no wheel events, and Windows scrolls under the real pointer. Raw input tells that a finger is there. Its contents are not read.
- A window can become active long after the click that opened it, so its owner is decided before each key (`rules::whose`).
- Parsec sends movement steps instead of positions while it hides its own pointer. The drawn one is streamed then.
- The app's shortcuts are recognised in the hook and never wait for a turn.
- The input thread never writes to the log. Another thread writes totals every five minutes, problems after 30 seconds, and a report asks for the latest ones.

## Reports

`src/report.rs` posts JSON to a Cloudflare Worker, which keeps reports in a private database for 90 days. The Worker has no key for this route, because anything in a public app is public. It limits size and reports per day. The app replaces the user name, PC name and the folder after `\Users\`, and the Worker cleans the text again.

## Known limits

Parsec's log is not a supported interface. Mirrored layouts, HDR, rotated screens, other vendors' virtual adapters and monitors connected after startup need more testing. Nothing recovers the layout after a crash except Windows itself, Win+P, or starting the app again for brightness.
