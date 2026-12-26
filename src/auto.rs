use super::*;
use std::{
    cell::RefCell,
    collections::HashSet,
    io::{Read, Seek, SeekFrom},
    os::windows::fs::MetadataExt,
    time::Instant,
};
pub const TIMER: usize = 801;
const GRACE: u64 = 5;
const STABLE: u64 = 60;
const SETTLE: u64 = 12;
#[derive(Debug, PartialEq)]
enum Event {
    Join(String),
    Leave(String),
    LastHint,
    Reset,
    Frames,
    /// The host opened a screen, which it does whenever its screen setting changes.
    Capture,
    /// The first picture of a stream is ready.
    Picture,
}
fn parse(line: &str) -> Option<Event> {
    let (prefix, msg) = line.trim_end().split_once("] ")?;
    if prefix.len() != 22 {
        return None;
    }
    if prefix.starts_with("[I ") {
        for (suffix, join) in [(" connected.", true), (" disconnected.", false)] {
            if let Some(peer) = msg.strip_suffix(suffix) {
                let (_, id) = peer.rsplit_once('#')?;
                if id.is_empty() || !id.bytes().all(|x| x.is_ascii_digit()) {
                    return None;
                }
                return Some(if join {
                    Event::Join(id.into())
                } else {
                    Event::Leave(id.into())
                });
            }
        }
        if msg == "FRAME: DXGI_ERROR_ACCESS_LOST" {
            return Some(Event::Reset);
        }
        if msg == "Virtual tablet removed due to client disconnect" {
            return Some(Event::LastHint);
        }
    }
    if prefix.starts_with("[D ") {
        match msg.split_once('=').map(|(k, _)| k.trim_end()) {
            Some("dxgi") => return Some(Event::Capture),
            Some("encode_y") => return Some(Event::Picture),
            _ => (),
        }
    }
    if prefix.starts_with("[D ") && msg.starts_with('[') {
        let (_, fps) = msg.split_once("] FPS:")?;
        if fps.split('/').next()?.parse::<f32>().ok()? > 0.0 {
            return Some(Event::Frames);
        }
    }
    None
}
#[derive(Default)]
struct Tail {
    offset: u64,
    created: Option<u64>,
    partial: Vec<u8>,
}
impl Tail {
    fn poll(&mut self, p: &std::path::Path) -> std::io::Result<Vec<Event>> {
        let mut f = std::fs::File::open(p)?;
        let meta = f.metadata()?;
        let id = meta.creation_time();
        if self.created.is_none() {
            self.created = Some(id);
            self.offset = meta.len();
            return Ok(vec![]);
        }
        if self.created != Some(id) || meta.len() < self.offset {
            self.created = Some(id);
            self.offset = 0;
            self.partial.clear();
        }
        if meta.len().saturating_sub(self.offset) > 1024 * 1024 {
            self.offset = meta.len() - 1024 * 1024;
            self.partial.clear();
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let mut bytes = Vec::new();
        f.take(1024 * 1024).read_to_end(&mut bytes)?;
        self.offset += bytes.len() as u64;
        self.partial.extend(bytes);
        let mut out = vec![];
        if let Some(end) = self.partial.iter().rposition(|&b| b == 10) {
            for line in self.partial[..end].split(|&b| b == 10) {
                if let Some(e) = parse(&String::from_utf8_lossy(line)) {
                    out.push(e)
                }
            }
            self.partial.drain(..=end);
        }
        if self.partial.len() > 32768 {
            self.partial.clear()
        }
        Ok(out)
    }
}
#[derive(Default)]
struct Session {
    peers: HashSet<String>,
    owned: bool,
    suppressed: bool,
    deadline: Option<u64>,
    hint: Option<u64>,
    since: u64,
    frames: Option<u64>,
    reports: u32,
    first_loss: Option<u64>,
    adapted: bool,
    pending: bool,
    stable: bool,
}
#[derive(PartialEq, Debug)]
enum Action {
    Start,
    Stop,
    Adapt,
    Stable,
    Quiet,
}
impl Session {
    fn event(&mut self, e: Event, t: u64) {
        match e {
            Event::Join(id) => {
                self.peers.insert(id);
                self.deadline = None;
                self.hint = None;
            }
            Event::Leave(id) => {
                self.hint = None;
                if self.peers.remove(&id) && self.peers.is_empty() {
                    self.deadline = Some(t + GRACE)
                }
            }
            Event::LastHint if self.peers.len() == 1 => self.hint = Some(t),
            Event::Frames => {
                if self.frames != Some(t) {
                    self.reports = self.reports.saturating_add(1)
                }
                self.frames = Some(t);
                self.hint = None
            }
            Event::Reset if self.owned && t >= self.since + SETTLE => {
                self.stable = false;
                self.frames = None;
                self.reports = 0;
                if !self.adapted && self.first_loss.is_some_and(|a| t - a <= 45) {
                    self.adapted = true;
                    self.pending = true;
                }
                self.first_loss = Some(t);
            }
            _ => {}
        }
    }
    fn decide(&mut self, t: u64, manual: bool, healthy: bool) -> Action {
        if self.hint.is_some_and(|a| t >= a + 15) {
            self.peers.clear();
            self.deadline = Some(t);
            self.hint = None;
        }
        if self.deadline.is_some_and(|d| t >= d) {
            *self = Self::default();
            return Action::Stop;
        }
        if self.peers.is_empty() || self.suppressed {
            return Action::Quiet;
        }
        if !self.owned {
            if manual {
                self.suppressed = true;
                return Action::Quiet;
            }
            self.owned = true;
            self.since = t;
            self.frames = None;
            self.reports = 0;
            return Action::Start;
        }
        if !healthy {
            self.stable = false;
            self.since = t;
            return Action::Quiet;
        }
        if self.pending {
            self.pending = false;
            self.first_loss = None;
            self.since = t;
            self.frames = None;
            self.reports = 0;
            return Action::Adapt;
        }
        if self.reports >= 3
            && !self.stable
            && t >= self.first_loss.unwrap_or(self.since).max(self.since) + STABLE
            && self.frames.is_some_and(|f| t - f <= 12)
        {
            self.stable = true;
            return Action::Stable;
        }
        Action::Quiet
    }
}
/// Parsec's log says when to go on. These are the longest waits, in seconds, in case
/// its lines change: for the first picture, and for the host to notice a change.
const STREAM_START: u64 = 4;
const NOTICED: u64 = 5;
/// The host takes over two seconds to notice, so an earlier line is about something
/// else. A second change sent before that is lost.
const TOO_SOON: std::time::Duration = std::time::Duration::from_millis(1500);
fn after(seconds: u64) -> Option<Instant> {
    Some(Instant::now() + std::time::Duration::from_secs(seconds))
}
/// Notices new connections while a Parsec screen is chosen, with or without Auto.
#[derive(Default)]
struct Arrivals {
    path: PathBuf,
    tail: Tail,
    peers: HashSet<String>,
    due: Option<Instant>,
    /// The screen to send once the cleared setting was noticed, and when it was cleared.
    cleared: Option<(String, Instant)>,
}
impl Arrivals {
    /// True when a stream starts: the first client, or one whose goodbye was not logged.
    /// Another guest must not interrupt a stream that is already running.
    fn event(&mut self, e: Event) -> bool {
        match e {
            Event::Join(id) => {
                let first = self.peers.is_empty();
                !self.peers.insert(id) || first
            }
            Event::Leave(id) => {
                self.peers.remove(&id);
                false
            }
            _ => false,
        }
    }
    /// Whether this line means that the current wait is over.
    fn ready(&self, e: &Event, now: Instant) -> bool {
        self.due.is_some()
            && match &self.cleared {
                None => *e == Event::Picture,
                Some((_, at)) => *e == Event::Capture && now >= *at + TOO_SOON,
            }
    }
    unsafe fn poll(&mut self) {
        if self.tail.created.is_none() {
            self.path = host_path();
            self.peers = connected(&self.path);
        }
        // Parsec locks the file for moments. The next poll reads what this one missed.
        for e in self.tail.poll(&self.path).unwrap_or_default() {
            if self.ready(&e, Instant::now()) {
                self.due = after(0);
            } else if self.event(e) {
                self.due = after(STREAM_START);
            }
        }
        // A cleared setting is always filled in again, even if the client left.
        if self.peers.is_empty() && self.cleared.is_none() {
            self.due = None;
        }
        if self.due.is_some_and(|d| Instant::now() >= d) && !engine::busy() {
            self.due = None;
            // Screens off already makes Parsec follow the main screen.
            if privacy::active() {
                self.due = self.cleared.as_ref().and_then(|_| after(NOTICED));
            } else if let Some((id, _)) = self.cleared.take() {
                capture::send(&id);
            } else if let Some(id) = capture::clear() {
                self.cleared = Some((id, Instant::now()));
                self.due = after(NOTICED);
            }
        }
    }
}
thread_local! {static ARRIVALS:RefCell<Option<Arrivals>>=const{RefCell::new(None)};}
pub unsafe fn arrivals() {
    if !capture::chosen() {
        ARRIVALS.with(|a| a.replace(None));
        return;
    }
    let mut a = ARRIVALS.with(|a| a.take()).unwrap_or_default();
    a.poll();
    ARRIVALS.with(|s| s.replace(Some(a)));
}
/// Tells when the last client has left, for two pointers. It changes nothing itself.
pub struct Guests {
    path: PathBuf,
    tail: Tail,
    start: Instant,
    session: Session,
}
impl Guests {
    pub fn new() -> Self {
        let path = host_path();
        let mut tail = Tail::default();
        let _ = tail.poll(&path);
        let session = Session {
            peers: connected(&path),
            suppressed: true,
            ..Default::default()
        };
        Self {
            path,
            tail,
            start: Instant::now(),
            session,
        }
    }
    pub fn left(&mut self) -> bool {
        let t = self.start.elapsed().as_secs();
        // Parsec locks the file for moments. The next poll reads what this one missed.
        for e in self.tail.poll(&self.path).unwrap_or_default() {
            self.session.event(e, t);
        }
        self.session.decide(t, true, true) == Action::Stop
    }
}
struct Watch {
    /// Screens off when a client connects.
    enabled: bool,
    /// Restore when the last client leaves.
    end: bool,
    tail: Tail,
    path: PathBuf,
    start: Instant,
    session: Session,
    status: &'static str,
    available: bool,
}
/// Parsec's own limit on streamed frames, if it is set. Read only.
pub fn stream_limit() -> Option<u32> {
    ["ProgramData", "APPDATA"].iter().find_map(|dir| {
        let p = PathBuf::from(std::env::var_os(dir)?)
            .join("Parsec")
            .join("config.json");
        fps_limit(&std::fs::read_to_string(p).ok()?)
    })
}
fn fps_limit(config: &str) -> Option<u32> {
    let (_, rest) = config.split_once("\"encoder_fps\"")?;
    let (entry, _) = rest.split_once('}')?;
    let (_, value) = entry.split_once("\"value\"")?;
    let digits: String = value
        .chars()
        .skip_while(|c| *c == ':' || c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok().filter(|v| *v > 0)
}
/// Clients connected right now, from the end of the log.
fn connected(p: &std::path::Path) -> HashSet<String> {
    let read = || {
        let mut f = std::fs::File::open(p)?;
        let len = f.metadata()?.len();
        f.seek(SeekFrom::Start(len.saturating_sub(4 << 20)))?;
        let mut bytes = vec![];
        f.read_to_end(&mut bytes)?;
        std::io::Result::Ok(bytes)
    };
    peers(&String::from_utf8_lossy(&read().unwrap_or_default()))
}
fn peers(log: &str) -> HashSet<String> {
    let mut now = HashSet::new();
    for line in log.lines() {
        match parse(line) {
            Some(Event::Join(id)) => {
                now.insert(id);
            }
            Some(Event::Leave(id)) => {
                now.remove(&id);
            }
            _ if line.contains("===== Parsec: Started") => now.clear(),
            _ => (),
        }
    }
    now
}
fn host_path() -> PathBuf {
    let mut options = vec![];
    for dir in ["ProgramData", "APPDATA"] {
        if let Some(base) = std::env::var_os(dir) {
            options.push(PathBuf::from(base).join("Parsec").join("log.txt"));
        }
    }
    options
        .into_iter()
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .unwrap_or_default()
}
thread_local! {static WATCH:RefCell<Option<Watch>>=const{RefCell::new(None)};}
impl Watch {
    fn say(&mut self, msg: &'static str) {
        if self.status != msg {
            self.status = msg;
            record(msg)
        }
    }
    fn new() -> Self {
        let enabled = settings::read(&settings::path(settings::AUTO), false);
        let mut w = Self {
            enabled,
            end: settings::read(&settings::path(settings::AUTO_END), enabled),
            path: PathBuf::new(),
            tail: Tail::default(),
            start: Instant::now(),
            session: Session::default(),
            status: "",
            available: false,
        };
        if w.enabled || w.end {
            w.path = host_path();
            w.available = w.tail.poll(&w.path).is_ok();
            // An open session keeps its screens as they are, but its end counts.
            w.session.peers = connected(&w.path);
            w.session.suppressed = !w.session.peers.is_empty();
        }
        w.say(if !w.enabled && !w.end {
            "Auto off"
        } else if w.available && !w.enabled {
            "Waiting for the last client to leave"
        } else if w.available {
            "Auto armed • next connection"
        } else {
            "Waiting for Parsec host log"
        });
        w
    }
    unsafe fn poll(&mut self, h: HWND) {
        if !self.enabled && !self.end {
            return;
        }
        let t = self.start.elapsed().as_secs();
        let events = match self.tail.poll(&self.path) {
            Ok(v) => v,
            Err(_) => {
                self.available = false;
                self.say("Cannot read host log • manual restore available");
                let p = host_path();
                if p != self.path && p.is_file() {
                    self.path = p;
                    self.tail = Tail::default();
                }
                return;
            }
        };
        if !self.available {
            self.available = true;
            self.say("Host log available")
        }
        for e in events {
            match e {
                Event::Join(_) => {
                    record("Host client joined");
                    if self.session.owned {
                        self.say("Reconnected • monitoring");
                        self.session.stable = false;
                        self.session.since = t;
                        self.session.reports = 0;
                    }
                }
                Event::Leave(_) => record("Host client left"),
                Event::Reset if self.session.owned && t >= self.session.since + SETTLE => {
                    self.say("Capture reset • checking recovery")
                }
                _ => {}
            }
            self.session.event(e, t);
        }
        if self.session.owned && !privacy::active() {
            self.session.owned = false;
            self.session.suppressed = true;
            self.say("Manual override • waiting for disconnect")
        }
        let before = self.session.deadline.is_some();
        let action = self
            .session
            .decide(t, privacy::active() || !self.enabled, privacy::healthy());
        match action {
            Action::Start => {
                pointers::stop();
                if privacy::auto_start(h) {
                    self.session.since = self.start.elapsed().as_secs();
                    match privacy::outputs() {
                        Some(n) => {
                            record(&format!("Auto routing: {n} black outputs"));
                            self.say("Auto active • checking stream")
                        }
                        None => self.say("Curtain fallback • check driver"),
                    }
                } else {
                    self.session.owned = false;
                    self.session.suppressed = true;
                    self.say(if engine::aborted() {
                        "Manual override • waiting for disconnect"
                    } else {
                        "Auto activation failed • check log"
                    })
                }
            }
            Action::Stop => {
                if self.end {
                    privacy::end_of_session(h);
                    self.say("Restored • waiting for next connection")
                } else {
                    self.say("Disconnected • nothing changed")
                }
            }
            Action::Adapt => {
                if privacy::expand() {
                    self.say("Repeated resets • enabling black outputs");
                    privacy::recheck(h);
                } else {
                    self.say("Repeated resets • no additional physical outputs")
                }
            }
            Action::Stable => self.say("60s without resets • recent FPS observed"),
            Action::Quiet => {
                if before && self.session.deadline.is_none() {
                    self.say("Auto armed • next connection")
                }
                if self.end && self.session.deadline.is_some() {
                    self.say("Disconnected • restoring after grace period")
                }
                if self.session.owned && self.session.deadline.is_none() && !privacy::healthy() {
                    self.say("Auto recovering display layout")
                }
                if self.session.owned
                    && self
                        .session
                        .frames
                        .map_or(t >= self.session.since + 30, |f| t >= f + 25)
                    && self.session.deadline.is_none()
                {
                    self.session.stable = false;
                    self.session.since = t;
                    self.session.reports = 0;
                    self.say("Waiting for fresh FPS evidence")
                }
            }
        }
    }
}
pub unsafe fn install(h: HWND) {
    if SetTimer(h, TIMER, 500, None) != 0 {
        WATCH.with(|s| s.replace(Some(Watch::new())));
    } else {
        record("Parsec monitor timer unavailable")
    }
}
pub unsafe fn poll(h: HWND) {
    let Some(mut w) = WATCH.with(|s| s.take()) else {
        return;
    };
    w.poll(h);
    WATCH.with(|s| s.replace(Some(w)));
}
/// Both options, whether Auto turned the screens off, and the latest status text.
pub fn label() -> (bool, bool, bool, &'static str) {
    WATCH.with(|s| {
        s.borrow()
            .as_ref()
            .map(|w| (w.enabled, w.end, w.session.owned, w.status))
            .unwrap_or((false, false, false, "Monitor unavailable"))
    })
}
pub fn toggle_end() {
    let Some(mut w) = WATCH.with(|s| s.take()) else {
        return;
    };
    let end = !w.end;
    if settings::save(&settings::path(settings::AUTO_END), end).is_err() {
        notify(Notice::AutoNotSaved);
        record("Cannot save automation preference");
    } else {
        record(&format!("Auto on Parsec disconnection={end}"));
        if w.enabled {
            w.end = end;
        } else {
            w = Watch::new();
        }
    }
    WATCH.with(|s| s.replace(Some(w)));
}
pub unsafe fn toggle(h: HWND) {
    let Some(w) = WATCH.with(|s| s.take()) else {
        return;
    };
    if settings::save(&settings::path(settings::AUTO), !w.enabled).is_err() {
        notify(Notice::AutoNotSaved);
        record("Cannot save automation preference");
        WATCH.with(|s| s.replace(Some(w)));
        return;
    }
    if w.session.owned {
        privacy::stop(h)
    }
    WATCH.with(|s| s.replace(Some(Watch::new())));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn peer(id: &str) -> Event {
        Event::Join(id.into())
    }
    #[test]
    fn reads_only_the_stream_limit() {
        let c = r#"[{"other":{"value":7}},{"encoder_fps": {"value": 30}, "x":{"value":9}}]"#;
        assert_eq!(fps_limit(c), Some(30));
        assert_eq!(fps_limit(r#"{"encoder_fps":{},"x":{"value":9}}"#), None);
        assert_eq!(fps_limit("{}"), None);
    }
    #[test]
    fn host_format_only() {
        assert_eq!(
            parse("[I 2026-12-24 19:42:36] Example User#830 connected."),
            Some(peer("830"))
        );
        assert_eq!(
            parse("[I 2026-12-24 19:44:35] Example User#830 disconnected."),
            Some(Event::Leave("830".into()))
        );
        assert_eq!(parse("[D 2026-12-24 19:42:36] IPC Connected."), None);
        assert_eq!(
            parse("[D 2026-12-24 19:42:36] [0] FPS:23.5/0, L:1"),
            Some(Event::Frames)
        );
        assert_eq!(
            parse("[I 2026-12-24 19:42:36] FRAME: DXGI_ERROR_ACCESS_LOST"),
            Some(Event::Reset)
        );
    }
    #[test]
    fn overlap_and_reconnect() {
        let mut s = Session::default();
        s.event(peer("1"), 0);
        assert_eq!(s.decide(0, false, false), Action::Start);
        s.event(peer("2"), 1);
        s.event(Event::Leave("1".into()), 2);
        assert_eq!(s.decide(9, true, true), Action::Quiet);
        s.event(Event::Leave("2".into()), 10);
        s.event(peer("2"), 13);
        assert_eq!(s.decide(16, true, true), Action::Quiet);
        s.event(Event::Leave("2".into()), 17);
        assert_eq!(s.decide(21, true, true), Action::Quiet);
        assert_eq!(s.decide(22, true, true), Action::Stop);
    }
    #[test]
    fn respects_manual() {
        let mut s = Session::default();
        s.event(peer("1"), 0);
        assert_eq!(s.decide(0, true, true), Action::Quiet);
        s.event(Event::Leave("1".into()), 1);
        assert_eq!(s.decide(5, true, true), Action::Quiet);
        // The end of the session is reported. What happens then is a separate option.
        assert_eq!(s.decide(6, true, true), Action::Stop)
    }
    #[test]
    fn sends_the_screen_once_per_stream() {
        let mut a = Arrivals::default();
        assert!(a.event(peer("1")));
        assert!(!a.event(peer("2")));
        assert!(!a.event(Event::Leave("1".into())));
        assert!(!a.event(Event::Leave("2".into())));
        assert!(a.event(peer("1")));
        assert!(a.event(peer("1")), "the goodbye was not logged");
    }
    #[test]
    fn waits_for_the_lines_parsec_writes() {
        let line = |s: &str| parse(&format!("[D 2026-12-26 01:39:02] {s}")).unwrap();
        let (capture, picture) = (line("dxgi          = 1.5"), line("encode_y      = 2000"));
        let now = Instant::now();
        let mut a = Arrivals::default();
        assert!(!a.ready(&picture, now), "nobody just connected");
        a.due = after(STREAM_START);
        assert!(!a.ready(&capture, now) && a.ready(&picture, now));
        a.cleared = Some((String::new(), now));
        assert!(!a.ready(&capture, now), "left over from the connection");
        assert!(!a.ready(&picture, now + TOO_SOON));
        assert!(a.ready(&capture, now + TOO_SOON));
    }
    #[test]
    fn finds_clients_that_are_already_connected() {
        let line = |what: &str| format!("[I 2026-12-26 00:00:00] Example User#{what}.\n");
        let log = [
            line("1 connected"),
            "[F 2026-12-26 00:00:00] ===== Parsec: Started =====\n".into(),
            line("2 connected"),
            line("3 connected"),
            line("2 disconnected"),
        ]
        .concat();
        assert_eq!(peers(&log), HashSet::from(["3".to_string()]));
        assert!(peers("").is_empty());
    }
    #[test]
    fn validate_after_resets() {
        let mut s = Session::default();
        s.event(peer("1"), 0);
        s.decide(0, false, false);
        for t in [1, 2, 3, 14] {
            s.event(Event::Reset, t);
            assert_eq!(s.decide(t, true, true), Action::Quiet);
        }
        s.event(Event::Reset, 32);
        assert_eq!(s.decide(32, true, true), Action::Adapt);
        s.event(Event::Reset, 37);
        s.event(Event::Reset, 52);
        assert_eq!(s.decide(52, true, true), Action::Quiet);
        assert_eq!(s.decide(120, true, true), Action::Quiet);
        s.event(Event::Frames, 121);
        assert_eq!(s.decide(121, true, true), Action::Quiet);
        s.event(Event::Frames, 122);
        s.event(Event::Frames, 123);
        assert_eq!(s.decide(123, true, true), Action::Stable);
        s.event(Event::Reset, 124);
        assert_eq!(s.decide(125, true, true), Action::Quiet);
        assert!(!s.stable);
    }
    #[test]
    fn missing_leave() {
        let mut s = Session::default();
        s.event(peer("1"), 0);
        s.decide(0, false, false);
        s.event(Event::LastHint, 10);
        s.event(Event::Frames, 11);
        assert_eq!(s.decide(26, true, true), Action::Quiet);
        s.event(Event::LastHint, 30);
        assert_eq!(s.decide(45, true, true), Action::Stop);
    }
    #[test]
    #[ignore = "reads the local Parsec host log without changing displays"]
    fn real_host_records() {
        let bytes = std::fs::read(host_path()).unwrap();
        let mut totals = [0usize; 5];
        for e in String::from_utf8_lossy(&bytes).lines().filter_map(parse) {
            totals[match e {
                Event::Capture | Event::Picture => continue,
                Event::Join(_) => 0,
                Event::Leave(_) => 1,
                Event::Reset => 2,
                Event::Frames => 3,
                Event::LastHint => 4,
            }] += 1;
        }
        println!("Host counts (joins, leaves, resets, fps, fallback hints) {totals:?}");
        assert!(totals[0] > 0 && totals[1] > 0);
    }
    #[test]
    fn partial_lines_and_truncation() {
        let p = std::env::temp_dir().join(format!(
            "ScreenRemoteHelper-{}-test.txt",
            std::process::id()
        ));
        std::fs::write(&p, b"[I 2026-12-24 10:20:30] stale#1 connected.\n").unwrap();
        let mut tail = Tail::default();
        assert!(tail.poll(&p).unwrap().is_empty());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(b"[I 2026-12-24 10:20:30] Test#3 conn")
            .unwrap();
        assert!(tail.poll(&p).unwrap().is_empty());
        std::fs::OpenOptions::new()
            .append(true)
            .open(&p)
            .unwrap()
            .write_all(b"ected.\r\n")
            .unwrap();
        assert_eq!(tail.poll(&p).unwrap(), vec![peer("3")]);
        std::fs::write(&p, b"[I 2026-12-24 10:20:30] Test#3 disconnected.\n").unwrap();
        assert_eq!(tail.poll(&p).unwrap(), vec![Event::Leave("3".into())]);
        std::fs::remove_file(p).unwrap();
    }
}
