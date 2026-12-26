# ScreenRemoteHelper agent guide

Read README.md, CONTEXT.md and TESTING.md before editing.

## Rules

- **This repository is public.** Never commit logs, names, emails, machine names, captures of real desktops, keys, build output, firmware or driver packages. Internal notes do not belong here.
- Ask the owner before pushing, tagging or publishing a release.
- The license is GPL-3.0-or-later. Check that any code or dependency you add is compatible, and add its notice to THIRD-PARTY-NOTICES.md.
- It must work on any PC. Never hard-code one machine's screens, IDs, ports or sizes.
- Keep it one portable x64 file, without a service or automatic elevation. The Parsec driver is a separate prerequisite. The app may read and change the local Parsec installation, including its settings.
- Leave left-click unassigned. Auto stays off until the user turns it on.
- Never send system standby, monitor power or lock commands.
- Preserve Ctrl+Alt+Shift+F9 and **Exit and restore**. Nothing may block them.
- Never remove a virtual monitor the app did not create.
- Nothing leaves the PC unless the user presses Send in **Report a problem**, and the window must show everything that is sent. The one exception is the update check, off by default, which only downloads from this repository's GitHub releases.
- Updates depend on the release files `ScreenRemoteHelper.exe` and `SHA256SUMS.txt`, on `vX.Y.Z` tags, and on `--probe` and `--after`. Do not rename or remove them.
- Treat Parsec's log as a hint. Do not infer a disconnect from an FPS gap, and do not copy raw Parsec events into our log.
- Two pointers sees every key and click. Never log or save typed text, window titles or program names (window classes are fine), and keep it off until the user turns it on.
- Do not promise privacy, uninterrupted video or general hardware support.

## Workflow

- Run `cargo fmt --check` and `.\build.ps1 -Offline` (without `-Offline` the first time).
- Live tests change real displays. Ask first, keep them short, and verify the original layout afterwards.
- Do not replace a running copy during a remote session. Check its path and PID before closing it.
- Update the docs with the code: usage in README.md, decisions in CONTEXT.md, checks in TESTING.md.
- No AI attribution or Co-Authored-By lines in commits.
- To release: set the version in Cargo.toml, build so Cargo.lock follows, commit, then push a matching `vX.Y.Z` tag. GitHub builds and publishes it.
