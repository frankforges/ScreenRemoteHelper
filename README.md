# ScreenRemoteHelper

A small Windows tray tool for PCs you control with [Parsec](https://parsec.app). It turns the host's physical screens off while you work remotely, and puts them back exactly as they were.

![The tray menu](docs/menu.png)

- **Screens off:** the desktop moves to a virtual monitor. Laptop panels turn off. External monitors go black and dim.
- **Virtual monitor:** add an extra one next to your real screens, whenever you want.
- **Resolution and refresh rate:** from HD to 4K, in 16:9 and 16:10, 30 to 144 Hz.
- **Automatic, if you want it:** turn the screens off when a Parsec client connects and restore them when it leaves.
- **Two pointers, experimental:** someone at the PC and someone on Parsec work at the same time, each with their own pointer.
- One portable file. No installer, no service, no administrator rights for normal use.

This is an independent project. It is not affiliated with or endorsed by Parsec or Unity.

**Early version:** it has been tested on very little hardware. Try it the first time while you are next to the PC.

## Get started

1. Install Parsec on the host with its [Virtual Display Driver](https://support.parsec.app/hc/en-us/articles/4422939339789-Overview-Prerequisites-and-Installation). It is not included here.
2. Download `ScreenRemoteHelper.exe` from [Releases](https://github.com/frankforges/ScreenRemoteHelper/releases) and run it. The file is not signed, so Windows may show a warning. `SHA256SUMS.txt` lets you check the download.
3. Right-click the monitor-and-moon icon in the notification area.

| Shortcut | Action |
| --- | --- |
| Ctrl+Alt+Shift+F8 | Screens off |
| Ctrl+Alt+Shift+F9 | Restore screens |
| Ctrl+Alt+Shift+F10 | Keep the layout during the 60-second test |
| Ctrl+Alt+Shift+F12 | Turn Two pointers off |

If the screens do not come back, press **Win+P** on the PC itself. Left-click does nothing on purpose, so a misclick cannot interrupt your work.

## What Screens off does

| Your screens | Result |
| --- | --- |
| Laptop only | The panel turns off. |
| Laptop with external monitors | The panel turns off. External monitors stay connected, black and dimmed. |
| Desktop with one monitor | The monitor is disconnected. If it keeps dropping out, it gets a black picture instead. |
| Desktop with several monitors | The main one is disconnected and the others go black and dimmed. |
| No virtual display driver | A black curtain covers the screens. They stay powered. |

External monitors stay connected because some docks reconnect a monitor that loses its signal, and each time the Parsec stream resets. If a monitor handles dimming badly, turn off **Dim black external monitors** under Advanced.

Started by hand, it stays on until you restore, even if Parsec disconnects. While the screens are off:

- Moving screens in Windows display settings has no lasting effect.
- Black monitors still count as desktop space. If a window opens there, focus it with Alt+Tab and press Win+Shift+Left Arrow.
- Keep laptops plugged in for long sessions.

## Virtual monitor beside your screens

**Advanced > Virtual monitor: on/off** shows whether one is on the desktop right now. Click it to add one to the right of your real screens, which stay on, or to remove it. Windows shows a short notification when it changes. Exiting the app removes it too.

It stays on when a Parsec client leaves, unless you turn on **Auto on Parsec disconnection**. Parsec can put back an older display layout at that moment, without the virtual monitor. The app then puts the monitor back where it was. If something turns it off again within 30 seconds, the app leaves it off and tells you.

The resolution you pick in the tray wins: if Parsec adapts the monitor to the device you connect from, the app sets your size again. To change the size, use the tray and not Windows settings.

Screens off uses a virtual monitor that is already there, and Restore leaves it in place. The same goes for one that Parsec added. ScreenRemoteHelper never removes a monitor it did not create. While the screens are off, the option becomes **Keep virtual monitor after restoring**.

## Resolution and refresh rate

Both are under **Advanced** and apply at once, with one short stream reset. The default is Full HD at 60 Hz.

- Parsec can still change the size when a client connects.
- If the driver lacks a rate for that size, the closest lower one is used.
- 90 and 120 Hz are not built into the driver. ScreenRemoteHelper can add them, which needs administrator permission once per size and rate. The driver has room for five, and existing entries are never replaced.
- The stream is never smoother than Parsec's own FPS limit.

**Windows main screen**, also under Advanced, moves the taskbar and the main screen to the monitor you pick. Adding the virtual monitor never does that. Only Screens off makes it the main screen, until you restore.

## Parsec menu

- **Screen shown in Parsec** picks the screen Parsec streams. The Windows main screen stays the same. The app saves the choice in Parsec's settings and restarts only Parsec's window and tray part, so connected clients stay connected and the picture changes after a few seconds. If you are also using this PC to control another one through Parsec, that window closes. Parsec starts every new connection on the main screen, so while a screen is chosen the app watches Parsec's local log and switches to your screen several seconds after you connect.
  - Screens off always shows the virtual monitor, and Restore brings your choice back.
  - Parsec forgets the choice when Windows restarts. The app remembers it and applies it again when it starts, or when that screen comes back.
- **Auto on Parsec connection** turns the screens off when the next client connects. It is off by default and reads Parsec's local log. A session that is already open is left alone. If you restore early, it stays out of the way until that session ends.
- **Auto on Parsec disconnection** restores the screens and turns the app's virtual monitor off, five seconds after the last client leaves. It also counts for a session that is already open, and for screens you turned off yourself. Until you choose, it follows the connection option, so turning that one on also restores at the end. Without it, nothing changes when a client leaves.
- **Two pointers** lets the person at the PC and the one on Parsec work at the same time. See below.
- The last line shows the driver version, or a link to Parsec's instructions if it is missing.

### Two pointers (experimental)

Each person gets a pointer and a window to type in. Turn on the virtual monitor, pick it under **Screen shown in Parsec**, and then turn on **Two pointers**. It is off by default, needs at least two screens, and turns off when the last Parsec client leaves, when you use Screens off, or with Ctrl+Alt+Shift+F12.

- The mouse, touchpad and keyboard of the PC come first. A local click ends whatever Parsec is dragging.
- Windows really has one pointer and one active window. In many programs both people can type at once. In others they take turns, and the windows flicker. A few letters can be lost if Windows refuses to change windows.
- A program opened with the mouse that appears on Parsec's screen counts as the Parsec user's until you click in it.
- It cannot control programs that run as administrator.
- It does not separate the two people. Both use the same Windows account, files and clipboard.
- Any software that imitates a mouse or keyboard counts as the Parsec user.

**Updates**, in the main menu, reads this repository's releases on GitHub. **Check now** looks once. **Check every day** and **Install updates automatically** are off by default. A new version must match the checksum of its release and start correctly before it replaces the file, and the app then restarts. It never updates by itself while the screens are off or the virtual monitor is on. The checksum catches damaged downloads. The file is not signed, so trust rests on this GitHub account.

**Start with Windows**, in the main menu, runs this copy of the file after you sign in. Turn it off and on again if you move the file.

## Privacy

The app sends nothing by itself. There is no telemetry, and update checks are off until you turn them on.

**Report a problem** opens a window that shows everything a report contains. It is sent only when you press **Send**, and you do not need a GitHub account.

- It contains your comment, the app and Windows versions, graphics and screen models, the app's settings, and the last 400 lines of the app's own log.
- If you used Two pointers, the log has its totals, such as clicks, turns and lost keys, and the technical type of the text fields that needed turns. That type can hint at which program it was. The log never has what you typed or window titles.
- It goes to the maintainer's private database and is deleted after 90 days. It is never published.
- Your Windows user name, PC name and email addresses are removed.
- Your IP address is not stored. A keyed hash of it, which changes daily, limits how many reports one sender can make.

You can also choose **Save to file**, or open a GitHub issue yourself. Issues are public.

## Limits

- This is not a security feature. Windows sign-in and permission prompts, new monitors or a crash can show content on the physical screens. The PC is not locked and local input is not blocked.
- Auto depends on the format of Parsec's log, which can change.
- The app talks to Parsec's driver through a [community-documented interface](https://github.com/nomi-san/parsec-vdd), tested with driver 0.45.
- "Stable" in the status means Parsec reported frames for a minute without a reset. It cannot see the picture on the other side.

## Build

You need stable Rust for `x86_64-pc-windows-msvc`, the Visual Studio C++ build tools and the Windows SDK. Then run `.\build.ps1`. The result is `target\release\ScreenRemoteHelper.exe`.

[CONTEXT.md](CONTEXT.md) explains the design and [TESTING.md](TESTING.md) lists the checks.

## License

Copyright (c) 2026 frankforges

ScreenRemoteHelper is free software under the [GNU General Public License](LICENSE), version 3 or, at your option, any later version. You can use, change and share it, but if you distribute a modified version you must share its source under the same license. It comes with no warranty.

Included third-party work keeps its own license. See [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
