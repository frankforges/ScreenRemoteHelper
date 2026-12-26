//! "Report a problem": shows everything that would be sent, and sends it only when
//! the user presses Send. Reports go to a private database, not to GitHub.
use super::*;
use windows_sys::Win32::{
    Graphics::Gdi::*, Networking::WinHttp::*, System::Registry::*, UI::HiDpi::*,
    UI::Input::KeyboardAndMouse::*,
};
// PENDING: replace with a neutral domain. See the frankforges-telemetry README.
const HOST: *const u16 = w!("frankforges-telemetry.fpasart.workers.dev");
const PATH: *const u16 = w!("/api/3/report");
const LOG_LINES: usize = 400;
const COMMENT_LIMIT: usize = 3000;
const CLASS: *const u16 = w!("ScreenRemoteHelper.Report");
const EM_LIMITTEXT: u32 = 0xc5;
const COMMENT: i32 = 10;
const SEND: i32 = 1;
const CANCEL: i32 = 2;
const SAVE: i32 = 3;
const DONE: u32 = WM_APP + 20;
static OPEN: AtomicIsize = AtomicIsize::new(0);
static CONTENT: Mutex<Option<Report>> = Mutex::new(None);
static ANSWER: Mutex<Option<Result<String, String>>> = Mutex::new(None);

#[derive(Clone, Default)]
struct Report {
    windows: String,
    driver: String,
    graphics: String,
    screens: String,
    settings: String,
    log: String,
}
/// Replace whole words only. Very short names must match exactly, or common
/// syllables would disappear from the text.
fn replace_word(text: &str, word: &str, with: &str) -> String {
    if word.is_empty() {
        return text.into();
    }
    let short = word.chars().count() < 3;
    let same = |a: &str| {
        if short {
            a == word
        } else {
            a.to_lowercase() == word.to_lowercase()
        }
    };
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if let Some(part) = rest.get(..word.len()) {
            if same(part)
                && edge(text[..i].chars().next_back())
                && edge(rest[word.len()..].chars().next())
            {
                out.push_str(with);
                i += word.len();
                continue;
            }
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}
/// The folder after \Users\ is the account name, even for another account.
fn hide_user_folders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.to_ascii_lowercase().find("\\users\\") {
        let start = at + 7;
        out.push_str(&rest[..start]);
        out.push_str("<user>");
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| matches!(c, '\\' | '/' | '"' | '\r' | '\n'))
            .unwrap_or(tail.len());
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}
/// Anything shaped like name@site.tld.
fn hide_emails(text: &str) -> String {
    let part = |c: char| c.is_alphanumeric() || "._%+-".contains(c);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let start = rest[..at]
            .char_indices()
            .rev()
            .take_while(|(_, c)| part(*c))
            .last()
            .map_or(at, |(i, _)| i);
        let tail = &rest[at + 1..];
        let end = tail.find(|c| !part(c)).unwrap_or(tail.len());
        let site = tail[..end].trim_end_matches('.');
        let email = start < at
            && site.rsplit_once('.').is_some_and(|(a, b)| {
                !a.is_empty() && b.len() > 1 && b.chars().all(char::is_alphabetic)
            });
        if email {
            out.push_str(&rest[..start]);
            out.push_str("<email>");
            rest = &tail[site.len()..];
        } else {
            out.push_str(&rest[..=at]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}
fn clean(text: &str) -> String {
    let mut s = hide_emails(&hide_user_folders(text));
    for (name, with) in [("USERNAME", "<user>"), ("COMPUTERNAME", "<pc>")] {
        s = replace_word(&s, &std::env::var(name).unwrap_or_default(), with);
    }
    s
}
unsafe fn version_value(name: *const u16) -> Option<String> {
    let key = w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion");
    let mut buf = [0u16; 128];
    let mut n = 256u32;
    let mut kind = 0;
    if RegGetValueW(
        HKEY_LOCAL_MACHINE,
        key,
        name,
        RRF_RT_REG_SZ | RRF_RT_REG_DWORD,
        &mut kind,
        buf.as_mut_ptr().cast(),
        &mut n,
    ) != 0
    {
        return None;
    }
    Some(if kind == REG_DWORD {
        (buf[0] as u32 | (buf[1] as u32) << 16).to_string()
    } else {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    })
}
unsafe fn graphics() -> String {
    let mut names: Vec<String> = vec![];
    let mut i = 0;
    loop {
        let mut d = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as _,
            ..Default::default()
        };
        if EnumDisplayDevicesW(null(), i, &mut d, 0) == 0 {
            break;
        }
        let end = d.DeviceString.iter().position(|&c| c == 0).unwrap_or(0);
        let name = String::from_utf16_lossy(&d.DeviceString[..end]);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
        i += 1;
    }
    names.join(", ")
}
fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\r\n")
}
unsafe fn gather() -> Report {
    pointers::write_totals();
    let v = engine::view();
    let get = |n| version_value(n).unwrap_or_else(|| "?".into());
    let screens: Vec<String> = privacy::screens()
        .into_iter()
        .map(|s| format!("{}{}", s.name, if s.main { " main" } else { "" }))
        .collect();
    let log = log_path()
        .and_then(|p| std::fs::read(p).ok())
        .map(|b| last_lines(&String::from_utf8_lossy(&b), LOG_LINES))
        .unwrap_or_else(|| "(no log)".into());
    Report {
        windows: format!(
            "{} ({}.{})",
            get(w!("DisplayVersion")),
            get(w!("CurrentBuild")),
            get(w!("UBR"))
        ),
        driver: vdd::version().map_or("not available".into(), |n| format!("0.{n}")),
        graphics: clean(&graphics()),
        screens: clean(&screens.join(", ")),
        settings: format!(
            "{}, auto {}, dimming {}, virtual monitor {}, two pointers {}, now {}",
            modes::preference().text(),
            if v.auto_enabled { "on" } else { "off" },
            if settings::dimming() { "on" } else { "off" },
            if v.virtual_on { "on" } else { "off" },
            if pointers::running() { "on" } else { "off" },
            if v.active { v.mode } else { "idle" }
        ),
        log: clean(&log),
    }
}
impl Report {
    fn preview(&self) -> String {
        format!(
            "Version: {}\r\nWindows: {}\r\nVirtual display driver: {}\r\nGraphics: {}\r\nScreens: {}\r\nSettings: {}\r\n\r\nLog\r\n\r\n{}\r\n",
            env!("CARGO_PKG_VERSION"),
            self.windows,
            self.driver,
            self.graphics,
            self.screens,
            self.settings,
            self.log
        )
    }
    fn json(&self, comment: &str) -> String {
        let fields = [
            ("version", env!("CARGO_PKG_VERSION")),
            ("windows", &self.windows),
            ("driver", &self.driver),
            ("graphics", &self.graphics),
            ("screens", &self.screens),
            ("settings", &self.settings),
            ("comment", comment),
            ("log", &self.log),
        ];
        let body: Vec<String> = fields
            .iter()
            .map(|(k, v)| format!("\"{k}\":{}", quote(v)))
            .collect();
        format!("{{{}}}", body.join(","))
    }
}
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 32 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
/// The report number in the Worker's answer.
fn receipt(text: &str) -> Option<String> {
    let (_, rest) = text.split_once("\"report\":\"")?;
    let id = rest.split_once('"')?.0;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.into())
}
pub struct Handle(pub *mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}
unsafe fn upload(body: &str) -> Result<String, String> {
    let fail = |what: &str| Err(format!("{what} (Windows error {})", GetLastError()));
    let session = Handle(WinHttpOpen(
        w!("ScreenRemoteHelper"),
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        null(),
        null(),
        0,
    ));
    if session.0.is_null() {
        return fail("Could not start a connection");
    }
    WinHttpSetTimeouts(session.0, 10000, 10000, 15000, 20000);
    let connection = Handle(WinHttpConnect(session.0, HOST, 443, 0));
    if connection.0.is_null() {
        return fail("Could not connect");
    }
    let request = Handle(WinHttpOpenRequest(
        connection.0,
        w!("POST"),
        PATH,
        null(),
        null(),
        null(),
        WINHTTP_FLAG_SECURE,
    ));
    if request.0.is_null() {
        return fail("Could not prepare the report");
    }
    if WinHttpSendRequest(
        request.0,
        w!("Content-Type: application/json"),
        u32::MAX,
        body.as_ptr().cast(),
        body.len() as u32,
        body.len() as u32,
        0,
    ) == 0
        || WinHttpReceiveResponse(request.0, null_mut()) == 0
    {
        return fail("The report service did not answer");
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
    let mut answer = vec![];
    let mut chunk = [0u8; 2048];
    let mut got = 0;
    while answer.len() < 16384
        && WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), 2048, &mut got) != 0
        && got > 0
    {
        answer.extend_from_slice(&chunk[..got as usize]);
    }
    match status {
        200 => receipt(&String::from_utf8_lossy(&answer))
            .ok_or_else(|| "The report service sent an unexpected answer".into()),
        429 => Err("The daily limit for reports was reached. Try again tomorrow".into()),
        s => Err(format!("The report service refused it (code {s})")),
    }
}
unsafe fn text_of(h: HWND) -> String {
    let mut buf = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n as usize])
}
unsafe fn comment(h: HWND) -> String {
    clean(text_of(GetDlgItem(h, COMMENT)).trim())
}
fn current() -> Report {
    CONTENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}
unsafe fn save(h: HWND) {
    let p = settings::path("report.txt");
    let text = format!(
        "What happened\r\n\r\n{}\r\n\r\n{}",
        comment(h),
        current().preview()
    );
    let ok =
        std::fs::create_dir_all(p.parent().unwrap()).is_ok() && std::fs::write(&p, text).is_ok();
    if ok {
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", p.display()))
            .spawn();
    } else {
        MessageBoxW(h, w!("Could not save the report."), NAME, MB_ICONERROR);
    }
}
unsafe fn finished(h: HWND) {
    let answer = ANSWER.lock().unwrap_or_else(|e| e.into_inner()).take();
    match answer {
        Some(Ok(id)) => {
            record(&format!("Problem report {id} sent"));
            let text = format!("Thank you. Your report number is {id}.");
            MessageBoxW(h, wide(&text).as_ptr(), NAME, MB_ICONINFORMATION);
            DestroyWindow(h);
        }
        Some(Err(e)) => {
            record("Problem report was not sent");
            let text = format!("The report was not sent.\n\n{e}.\n\nYou can use Save to file and share it yourself.");
            MessageBoxW(h, wide(&text).as_ptr(), NAME, MB_ICONWARNING);
            EnableWindow(GetDlgItem(h, SEND), 1);
            SetWindowTextW(GetDlgItem(h, SEND), w!("Send"));
        }
        None => {}
    }
}
unsafe extern "system" fn proc(h: HWND, msg: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => match (a & 0xffff) as i32 {
            SEND => {
                EnableWindow(GetDlgItem(h, SEND), 0);
                SetWindowTextW(GetDlgItem(h, SEND), w!("Sending..."));
                let body = current().json(&comment(h));
                let window = h as isize;
                std::thread::spawn(move || {
                    let answer = upload(&body);
                    *ANSWER.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
                    PostMessageW(window as HWND, DONE, 0, 0);
                });
            }
            SAVE => save(h),
            CANCEL => {
                DestroyWindow(h);
            }
            _ => {}
        },
        DONE => finished(h),
        WM_CTLCOLORSTATIC => {
            SetBkMode(a as HDC, TRANSPARENT as _);
            return GetSysColorBrush(COLOR_WINDOW) as _;
        }
        WM_DESTROY => {
            OPEN.store(0, Ordering::SeqCst);
            PostQuitMessage(0);
        }
        _ => return DefWindowProcW(h, msg, a, b),
    }
    0
}
unsafe fn build(content: &Report) -> HWND {
    let i = GetModuleHandleW(null());
    let wc = WNDCLASSW {
        lpfnWndProc: Some(proc),
        hInstance: i,
        lpszClassName: CLASS,
        hIcon: LoadIconW(i, 1usize as _),
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        hbrBackground: GetSysColorBrush(COLOR_WINDOW),
        ..Default::default()
    };
    RegisterClassW(&wc);
    let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let mut at = POINT::default();
    GetCursorPos(&mut at);
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as _,
        ..Default::default()
    };
    let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTOPRIMARY);
    GetMonitorInfoW(monitor, &mut info);
    let (mut dpi, mut dy) = (96, 96);
    GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy);
    let s = |v: i32| v * dpi as i32 / 96;
    let mut r = RECT {
        left: 0,
        top: 0,
        right: s(640),
        bottom: s(560),
    };
    AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi);
    let (w, height) = (r.right - r.left, r.bottom - r.top);
    let area = info.rcWork;
    let h = CreateWindowExW(
        0,
        CLASS,
        w!("Report a problem"),
        style,
        area.left + (area.right - area.left - w) / 2,
        area.top + ((area.bottom - area.top - height) / 2).max(0),
        w,
        height,
        null_mut(),
        null_mut(),
        i,
        null(),
    );
    if h.is_null() {
        return h;
    }
    let mut m = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as _,
        ..Default::default()
    };
    SystemParametersInfoForDpi(
        SPI_GETNONCLIENTMETRICS,
        m.cbSize,
        (&mut m as *mut NONCLIENTMETRICSW).cast(),
        0,
        dpi,
    );
    let font = CreateFontIndirectW(&m.lfMessageFont);
    let add = |class, text: *const u16, style: u32, id: i32, x, y, w, height| {
        let c = CreateWindowExW(
            0,
            class,
            text,
            WS_CHILD | WS_VISIBLE | style,
            s(x),
            s(y),
            s(w),
            s(height),
            h,
            id as usize as _,
            i,
            null(),
        );
        SendMessageW(c, WM_SETFONT, font as usize, 1);
        c
    };
    let edit = WS_BORDER | WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL) as u32;
    let (label, field, button) = (w!("STATIC"), w!("EDIT"), w!("BUTTON"));
    add(label, w!("What happened?"), 0, -1, 16, 14, 608, 20);
    let first = add(
        field,
        w!(""),
        edit | WS_TABSTOP | ES_WANTRETURN as u32,
        COMMENT,
        16,
        38,
        608,
        100,
    );
    SendMessageW(first, EM_LIMITTEXT, COMMENT_LIMIT, 0);
    add(label, w!("This is everything else that will be sent. Your Windows user name and PC name are removed. The report is private, and nothing is sent until you press Send."), 0, -1, 16, 150, 608, 38);
    let preview = add(
        field,
        w!(""),
        edit | WS_TABSTOP | ES_READONLY as u32,
        11,
        16,
        192,
        608,
        306,
    );
    SendMessageW(preview, EM_LIMITTEXT, 0, 0);
    SetWindowTextW(preview, wide(&content.preview()).as_ptr());
    add(
        button,
        w!("Save to file"),
        WS_TABSTOP,
        SAVE,
        16,
        514,
        110,
        30,
    );
    add(button, w!("Cancel"), WS_TABSTOP, CANCEL, 404, 514, 105, 30);
    add(
        button,
        w!("Send"),
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        SEND,
        519,
        514,
        105,
        30,
    );
    ShowWindow(h, SW_SHOWNORMAL);
    SetForegroundWindow(h);
    SetFocus(first);
    h
}
/// One window at a time, on its own thread, so the tray stays usable.
pub fn open() {
    let existing = OPEN.load(Ordering::SeqCst);
    if existing != 0 {
        if existing > 1 {
            unsafe { SetForegroundWindow(existing as HWND) };
        }
        return;
    }
    OPEN.store(1, Ordering::SeqCst);
    std::thread::spawn(|| unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let content = gather();
        *CONTENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(content.clone());
        let h = build(&content);
        if h.is_null() {
            OPEN.store(0, Ordering::SeqCst);
            return;
        }
        OPEN.store(h as isize, Ordering::SeqCst);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(h, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn personal_names_are_removed_without_damaging_text() {
        assert_eq!(
            replace_word("AE aerial SAE AE.", "AE", "<user>"),
            "<user> aerial SAE <user>."
        );
        assert_eq!(
            replace_word("on Office-PC, office-pc2", "office-pc", "<pc>"),
            "on <pc>, office-pc2"
        );
        assert_eq!(replace_word("José × 2", "José", "<user>"), "<user> × 2");
        assert_eq!(
            hide_user_folders("a C:\\Users\\Jane Doe\\x and d:\\users\\bob"),
            "a C:\\Users\\<user>\\x and d:\\users\\<user>"
        );
    }
    #[test]
    fn emails_are_removed_but_modes_stay() {
        assert_eq!(
            hide_emails("to jo.se+x@mail.example.com. Mode 1920x1080@60, @me"),
            "to <email>. Mode 1920x1080@60, @me"
        );
        assert_eq!(hide_emails("ñandú@sitio.es"), "<email>");
    }
    #[test]
    fn json_is_escaped_and_answers_are_checked() {
        assert_eq!(quote("a\"b\\c\r\n×"), "\"a\\\"b\\\\c\\u000d\\n×\"");
        assert_eq!(receipt(r#"{"report":"ab12"}"#).as_deref(), Some("ab12"));
        assert_eq!(receipt(r#"{"report":"a b"}"#), None);
        assert_eq!(receipt("{}"), None);
    }
    #[test]
    #[ignore = "sends a made-up report to the real service"]
    fn live_upload() {
        let r = Report {
            windows: "test".into(),
            log: "Synthetic test log".into(),
            ..Default::default()
        };
        let answer = unsafe { upload(&r.json("Automatic test, please ignore")) };
        println!("{answer:?}");
        assert!(answer.is_ok());
    }
    #[test]
    fn only_the_end_of_the_log_is_used() {
        assert_eq!(last_lines("a\nb\nc", 2), "b\r\nc");
        assert_eq!(last_lines("a", 5), "a");
    }
}
