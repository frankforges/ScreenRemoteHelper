//! Decides what happens to each event. No Windows calls, so it can be tested.
//! Windows has one real pointer. The person using it is the owner. The other one's
//! moves only update a drawn pointer until they click or the owner pauses. The person at
//! this PC comes first: they get the pointer back as soon as they move or scroll.
/// How long local input must rest before remote moves take the real pointer.
pub const IDLE: u64 = 1000;
/// A button held this long without any event is treated as lost.
const STUCK: u64 = 15000;
pub type P = (i32, i32);
/// Left, top, right, bottom. Right and bottom are outside.
pub type Area = (i32, i32, i32, i32);
fn inside(p: P, a: Area) -> bool {
    p.0 >= a.0 && p.0 < a.2 && p.1 >= a.1 && p.1 < a.3
}
fn into(p: P, a: Area) -> P {
    (p.0.clamp(a.0, a.2 - 1), p.1.clamp(a.1, a.3 - 1))
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum User {
    Local,
    Remote,
}
use User::*;
impl User {
    pub fn other(self) -> User {
        if self == Local {
            Remote
        } else {
            Local
        }
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ev {
    Move,
    Down(u8),
    Up(u8),
    Wheel,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Out {
    Pass,
    Drop,
    /// Drop the event, put the real pointer here, then repeat the event if it was not a move.
    Take(P),
    /// Like `Take`, but first let go of these buttons of the other person.
    Break(P, u8),
    /// Scroll the window under this person's own pointer. If it cannot, use `take`.
    Direct,
}
pub struct Mouse {
    pub owner: User,
    pub pos: [P; 2],
    /// The screen Parsec shows. The remote pointer never leaves it.
    pub screen: Option<Area>,
    /// Moves read as positions, moves read as steps.
    pub kinds: [u32; 2],
    /// The last remote move was a step: Parsec does not draw a pointer of its own now.
    pub stepping: bool,
    held: [u8; 2],
    ignored: [u8; 2],
    last: [u64; 2],
}
fn far(a: P, b: P) -> i32 {
    (a.0 - b.0).abs().max((a.1 - b.1).abs())
}
impl Mouse {
    pub fn new(at: P) -> Self {
        Self {
            owner: Local,
            pos: [at; 2],
            screen: None,
            kinds: [0; 2],
            stepping: false,
            held: [0; 2],
            ignored: [0; 2],
            last: [0; 2],
        }
    }
    /// Parsec sends positions on its screen, and steps while the pointer is hidden.
    /// A step is added to the real pointer, which may be on another screen.
    fn relative(&self, pt: P, real: P) -> bool {
        let own = self.pos[Remote as usize];
        match self.screen {
            // A position is always on the screen, so anything outside is a step.
            Some(a) if !inside(pt, a) => true,
            // Also with the real pointer just outside, where a step can cross the edge.
            _ => far(pt, real) < 150 && far(pt, own) > 300,
        }
    }
    /// The remote person has the real pointer, but it is not on their screen.
    pub fn astray(&self, real: P) -> bool {
        self.owner == Remote && self.screen.is_some_and(|a| !inside(real, a))
    }
    /// `pt` is where Windows would put the pointer, `real` is where it is now.
    pub fn event(
        &mut self,
        u: User,
        e: Ev,
        pt: P,
        real: P,
        now: u64,
        clamp: impl Fn(P, P) -> P,
    ) -> Out {
        let (me, them) = (u as usize, u.other() as usize);
        if now.saturating_sub(self.last[them]) > STUCK {
            self.held[them] = 0;
        }
        let free = self.held[them] == 0;
        let idle = u == Local || now.saturating_sub(self.last[them]) > IDLE;
        self.last[me] = now;
        let mine = self.owner == u;
        match e {
            Ev::Move => {
                let from = self.pos[me];
                let relative = u == Local || self.relative(pt, real);
                if u == Remote {
                    self.kinds[relative as usize] += 1;
                    self.stepping = relative;
                }
                // Just became the owner: the real pointer is still on its way here, and
                // a step counted from the old place would end at the edge.
                let behind =
                    u == Remote && relative && self.screen.is_some_and(|a| !inside(real, a));
                let mut to = if mine && !behind || !relative {
                    pt
                } else {
                    (from.0 + pt.0 - real.0, from.1 + pt.1 - real.1)
                };
                to = match self.screen.filter(|_| u == Remote) {
                    Some(a) => into(to, a),
                    None => clamp(from, to),
                };
                self.pos[me] = to;
                if mine {
                    // The real pointer must not follow a step out of the remote screen.
                    if u == Remote && self.screen.is_some() && to != pt {
                        Out::Take(to)
                    } else {
                        Out::Pass
                    }
                } else if free && idle {
                    self.owner = u;
                    Out::Take(to)
                } else {
                    Out::Drop
                }
            }
            Ev::Down(b) => {
                // A new press, so the release of an ignored one is not coming any more.
                self.ignored[me] &= !b;
                if mine {
                    self.held[me] |= b;
                    Out::Pass
                } else if free {
                    self.owner = u;
                    self.held[me] |= b;
                    Out::Take(self.pos[me])
                } else if u == Local {
                    // A click at this PC always works, and ends a remote drag.
                    let theirs = std::mem::take(&mut self.held[them]);
                    self.ignored[them] |= theirs;
                    self.owner = u;
                    self.held[me] |= b;
                    Out::Break(self.pos[me], theirs)
                } else {
                    self.ignored[me] |= b;
                    Out::Drop
                }
            }
            Ev::Up(b) => {
                if self.ignored[me] & b != 0 {
                    self.ignored[me] &= !b;
                    return Out::Drop;
                }
                if self.held[me] & b == 0 && self.held[them] & b != 0 {
                    // It can only end the other person's press, whatever its label says.
                    self.held[them] &= !b;
                    return Out::Pass;
                }
                self.held[me] &= !b;
                if mine {
                    Out::Pass
                } else {
                    Out::Drop
                }
            }
            Ev::Wheel => {
                if mine {
                    Out::Pass
                } else if u == Local && free {
                    self.take(u)
                } else {
                    Out::Direct
                }
            }
        }
    }
    /// Windows says that no button is down. True if a release was missed.
    pub fn none_down(&mut self) -> bool {
        std::mem::take(&mut self.held) != [0, 0]
    }
    pub fn holds(&self, u: User) -> u8 {
        self.held[u as usize]
    }
    /// Fingers are on this PC's touchpad. Windows scrolls the window under the real pointer
    /// without any event, so the pointer has to be back before that.
    pub fn touch(&mut self, now: u64) -> Out {
        self.last[Local as usize] = now;
        if self.owner == Local {
            Out::Pass
        } else {
            self.take(Local)
        }
    }
    /// Give this person the real pointer, unless the other one is dragging.
    pub fn take(&mut self, u: User) -> Out {
        if self.held[u.other() as usize] != 0 {
            return Out::Drop;
        }
        self.owner = u;
        Out::Take(self.pos[u as usize])
    }
}

/// A click opens a window up to this much later.
const OPENS: u64 = 5000;
/// Whose window it is that became active without a click on it, like a program that
/// opens some time after a click on the taskbar.
pub fn whose(
    launched: Option<User>,
    on_remote_screen: bool,
    last_click: Option<(User, u64)>,
    now: u64,
) -> User {
    if let Some(u) = launched {
        return u; // Opened or picked with their keyboard.
    }
    let remote_clicked = last_click.is_some_and(|(u, at)| u == Remote && now < at + OPENS);
    if on_remote_screen || remote_clicked {
        Remote
    } else {
        Local
    }
}
/// Windows has one active window. Its person types normally. The other person's keys go
/// straight to their own window when that program accepts them, and otherwise wait for a
/// turn as the active window. Waiting keys stay in order, in memory only.
pub struct Keys<K> {
    pub active: User,
    last: [u64; 2],
    /// Modifiers Windows sees as held, by the person who holds them.
    held: [Vec<u16>; 2],
    /// Every key that is down, and where its press went.
    down: [Vec<(u16, K, Route)>; 2],
    queue: std::collections::VecDeque<Waiting<K>>,
    /// Longest time a key had to wait.
    pub longest: u64,
}
struct Waiting<K> {
    user: User,
    key: K,
    since: u64,
    shortcut: bool,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Route {
    Passed,
    Direct,
    /// A modifier that only this program knows about.
    Kept,
    Queued,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum To {
    /// Let Windows deliver it to the active window.
    Pass,
    /// Send it to this person's own window.
    Direct,
    /// Nothing to deliver now.
    Stop,
}
pub struct Press<K> {
    pub user: User,
    pub code: u16,
    pub down: bool,
    pub key: K,
    /// Needs the real active window, like Ctrl+C.
    pub shortcut: bool,
    /// Their window accepts keys while inactive.
    pub direct: bool,
    /// False while a click may be changing the active window.
    pub settled: bool,
}
/// Pause after a key before the other person may become active. Shorter means less
/// waiting, and more flicker while both type in programs that need turns.
pub const GAP: u64 = 150;
pub fn modifier(code: u16) -> bool {
    matches!(code, 0x10..=0x12 | 0xa0..=0xa5 | 0x5b | 0x5c)
}
impl<K: Clone> Keys<K> {
    pub fn new() -> Self {
        Self {
            active: Local,
            last: [0; 2],
            held: [vec![], vec![]],
            down: [vec![], vec![]],
            queue: Default::default(),
            longest: 0,
        }
    }
    pub fn holds(&self, u: User, codes: &[u16]) -> bool {
        self.down[u as usize].iter().any(|d| codes.contains(&d.0))
    }
    fn waits(&self, u: User) -> bool {
        self.queue.iter().any(|w| w.user == u)
    }
    fn push(&mut self, user: User, key: K, since: u64, shortcut: bool) {
        if self.queue.len() < 500 {
            self.queue.push_back(Waiting {
                user,
                key,
                since,
                shortcut,
            });
        }
    }
    pub fn event(&mut self, p: Press<K>, now: u64) -> To {
        let (u, i) = (p.user, p.user as usize);
        let at = self.down[i].iter().position(|d| d.0 == p.code);
        if !p.down {
            // A release follows its press, or a key could stay stuck.
            let route = at.map_or(Route::Passed, |n| self.down[i].remove(n).2);
            return match route {
                Route::Kept => To::Stop,
                Route::Direct => To::Direct,
                Route::Queued if self.waits(u) => {
                    self.push(u, p.key, now, p.shortcut);
                    To::Stop
                }
                Route::Queued | Route::Passed => {
                    self.held[i].retain(|c| *c != p.code);
                    if self.active == u {
                        self.last[i] = now;
                    }
                    To::Pass
                }
            };
        }
        let route = if self.active == u && self.queue.is_empty() && p.settled {
            self.last[i] = now;
            self.hold(u, p.code, true);
            Route::Passed
        } else if p.direct && p.settled && !p.shortcut && !self.waits(u) {
            if modifier(p.code) {
                Route::Kept
            } else {
                Route::Direct
            }
        } else {
            // A shortcut needs the modifiers that were kept back until now.
            let mut kept = vec![];
            for d in self.down[i].iter_mut().filter(|d| d.2 == Route::Kept) {
                d.2 = Route::Queued;
                if d.0 != p.code {
                    kept.push(d.1.clone());
                }
            }
            for k in kept {
                self.push(u, k, now, p.shortcut);
            }
            self.push(u, p.key.clone(), now, p.shortcut);
            Route::Queued
        };
        match at {
            Some(n) => self.down[i][n].2 = route,
            None => self.down[i].push((p.code, p.key, route)),
        }
        match route {
            Route::Passed => To::Pass,
            Route::Direct => To::Direct,
            _ => To::Stop,
        }
    }
    fn hold(&mut self, u: User, code: u16, down: bool) {
        let list = &mut self.held[u as usize];
        list.retain(|c| *c != code);
        if down && modifier(code) {
            list.push(code);
        }
    }
    /// Who waits first.
    pub fn first(&self) -> Option<User> {
        self.queue.front().map(|w| w.user)
    }
    /// Whether that person's turn can start. The flag says the window must change.
    pub fn next(&self, now: u64) -> Option<(User, bool)> {
        let u = self.first()?;
        if u == self.active {
            return Some((u, false));
        }
        let a = self.active as usize;
        let quiet = now.saturating_sub(self.last[a]);
        // Do not interrupt a shortcut, unless the release got lost.
        let ready = quiet >= GAP && (self.held[a].is_empty() || quiet >= 2000);
        ready.then_some((u, true))
    }
    fn pop(&mut self, u: User, now: u64) -> Vec<K> {
        let mut keys = vec![];
        while self.queue.front().is_some_and(|w| w.user == u) {
            let w = self.queue.pop_front().unwrap();
            self.longest = self.longest.max(now.saturating_sub(w.since));
            keys.push(w.key);
        }
        keys
    }
    /// Keys that only waited for a click to finish. They can go straight to the window.
    pub fn take_direct(&mut self, now: u64) -> Option<(User, Vec<K>)> {
        let u = self.first()?;
        if u == self.active || self.queue.iter().any(|w| w.user == u && w.shortcut) {
            return None;
        }
        for d in &mut self.down[u as usize] {
            if d.2 == Route::Queued {
                d.2 = if modifier(d.0) {
                    Route::Kept
                } else {
                    Route::Direct
                };
            }
        }
        Some((u, self.pop(u, now)))
    }
    /// That person is active now: their waiting keys, for Windows to deliver. `code`
    /// reads the key and whether it goes down.
    pub fn take(&mut self, now: u64, code: impl Fn(&K) -> (u16, bool)) -> Vec<K> {
        let Some(u) = self.first() else {
            return vec![];
        };
        if u != self.active {
            self.held[self.active as usize].clear();
            self.active = u;
        }
        self.last[u as usize] = now;
        let keys = self.pop(u, now);
        for k in &keys {
            let (code, down) = code(k);
            self.hold(u, code, down);
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn any(_: P, to: P) -> P {
        to
    }
    fn pair() -> Mouse {
        let mut m = Mouse::new((100, 100));
        m.pos[Remote as usize] = (2000, 500);
        m
    }
    #[test]
    fn both_move_without_disturbing_each_other() {
        let mut m = pair();
        assert_eq!(
            m.event(Local, Ev::Move, (105, 100), (100, 100), 1000, any),
            Out::Pass
        );
        assert_eq!(
            m.event(Remote, Ev::Move, (2010, 510), (105, 100), 1001, any),
            Out::Drop
        );
        assert_eq!(
            m.event(Local, Ev::Move, (110, 100), (105, 100), 1002, any),
            Out::Pass
        );
        assert_eq!(m.pos, [(110, 100), (2010, 510)]);
    }
    #[test]
    fn click_takes_the_pointer_and_the_other_keeps_their_place() {
        let mut m = pair();
        m.event(Local, Ev::Move, (105, 100), (100, 100), 1000, any);
        assert_eq!(
            m.event(Remote, Ev::Down(1), (105, 100), (105, 100), 1001, any),
            Out::Take((2000, 500))
        );
        // Local moves relative to where the real pointer is now.
        assert_eq!(
            m.event(Local, Ev::Move, (2003, 502), (2000, 500), 1002, any),
            Out::Drop
        );
        assert_eq!(m.pos[Local as usize], (108, 102));
        // A remote click during a local press is ignored, together with its release.
        assert_eq!(
            m.event(Remote, Ev::Up(1), (2000, 500), (2000, 500), 1003, any),
            Out::Pass
        );
        assert_eq!(
            m.event(Local, Ev::Down(1), (2000, 500), (2000, 500), 1004, any),
            Out::Take((108, 102))
        );
        assert_eq!(
            m.event(Remote, Ev::Down(1), (108, 102), (108, 102), 1005, any),
            Out::Drop
        );
        assert_eq!(
            m.event(Remote, Ev::Up(1), (108, 102), (108, 102), 1006, any),
            Out::Drop
        );
        assert_eq!(m.holds(Local), 1);
        assert_eq!(
            m.event(Local, Ev::Up(1), (108, 102), (108, 102), 1007, any),
            Out::Pass
        );
    }
    #[test]
    fn pointer_changes_hands_after_a_pause_but_not_during_a_drag() {
        let mut m = pair();
        m.event(Local, Ev::Move, (105, 100), (100, 100), 1000, any);
        assert_eq!(
            m.event(Remote, Ev::Move, (2001, 500), (105, 100), 2100, any),
            Out::Take((2001, 500))
        );
        m.event(Remote, Ev::Down(1), (2001, 500), (2001, 500), 2101, any);
        assert_eq!(
            m.event(Local, Ev::Move, (2002, 500), (2001, 500), 3000, any),
            Out::Drop
        );
        assert_eq!(
            m.event(Local, Ev::Wheel, (2001, 500), (2001, 500), 3001, any),
            Out::Direct
        );
        // Remote vanished while holding a button.
        assert_eq!(
            m.event(Local, Ev::Move, (2002, 500), (2001, 500), 20000, any),
            Out::Take((107, 100))
        );
    }
    #[test]
    fn remote_pointer_stays_on_its_screen() {
        // The case from the first real test: local works on another screen and Parsec
        // sends a large step, which looks like a position next to the local pointer.
        let mut m = Mouse::new((5000, -500));
        m.screen = Some((0, 0, 3200, 1800));
        m.pos[Remote as usize] = (1000, 900);
        m.event(Local, Ev::Move, (5001, -500), (5000, -500), 1000, any);
        assert_eq!(
            m.event(Remote, Ev::Move, (5201, -500), (5001, -500), 1001, any),
            Out::Drop
        );
        assert_eq!(m.pos[Remote as usize], (1200, 900));
        assert!(m.stepping);
        assert_eq!(
            m.event(Remote, Ev::Wheel, (5001, -500), (5001, -500), 1002, any),
            Out::Direct
        );
        // The window there could not scroll without the real pointer.
        assert_eq!(m.take(Remote), Out::Take((1200, 900)));
        // As the owner, a step past the edge stops there.
        assert_eq!(
            m.event(Remote, Ev::Move, (3300, 900), (1200, 900), 1003, any),
            Out::Take((3199, 900))
        );
        // Positions still work, also right after steps.
        assert_eq!(
            m.event(Remote, Ev::Move, (40, 50), (3199, 900), 1004, any),
            Out::Pass
        );
        assert_eq!(m.pos, [(5001, -500), (40, 50)]);
        assert!(!m.stepping);
    }
    #[test]
    fn local_input_comes_first() {
        let mut m = pair();
        let mut now = 1000;
        // Slow scrolling here, while the remote person moves and scrolls all the time.
        for _ in 0..10 {
            assert_eq!(
                m.event(Local, Ev::Wheel, (100, 100), (100, 100), now, any),
                Out::Pass
            );
            for _ in 0..8 {
                now += 100;
                let x = 2000 + now as i32 % 50;
                assert_eq!(
                    m.event(Remote, Ev::Move, (x, 500), (100, 100), now, any),
                    Out::Drop
                );
                assert_eq!(
                    m.event(Remote, Ev::Wheel, (100, 100), (100, 100), now, any),
                    Out::Direct
                );
            }
        }
        // After a remote click, the next local move has the real pointer again.
        let at = m.pos[Remote as usize];
        assert_eq!(
            m.event(Remote, Ev::Down(1), at, at, now, any),
            Out::Take(at)
        );
        assert_eq!(m.event(Remote, Ev::Up(1), at, at, now + 1, any), Out::Pass);
        assert_eq!(
            m.event(Local, Ev::Move, (at.0 + 3, at.1), at, now + 2, any),
            Out::Take((103, 100))
        );
    }
    #[test]
    fn fingers_on_the_touchpad_bring_the_pointer_back() {
        let mut m = pair();
        m.event(Local, Ev::Move, (105, 100), (100, 100), 1000, any);
        let at = m.pos[Remote as usize];
        assert_eq!(
            m.event(Remote, Ev::Move, at, (105, 100), 2100, any),
            Out::Take(at)
        );
        assert_eq!(m.touch(2101), Out::Take((105, 100)));
        // Remote moves cannot take it while the fingers stay there.
        for now in (2200..6000).step_by(100) {
            assert_eq!(m.touch(now), Out::Pass);
            assert_eq!(
                m.event(Remote, Ev::Move, at, (105, 100), now + 1, any),
                Out::Drop
            );
        }
        // Not in the middle of a remote drag.
        m.event(Remote, Ev::Down(1), at, (105, 100), 6000, any);
        assert_eq!(m.touch(6001), Out::Drop);
        m.event(Remote, Ev::Up(1), at, at, 6002, any);
        assert_eq!(m.touch(6003), Out::Take((105, 100)));
    }
    #[test]
    fn a_lost_release_never_blocks_this_pc() {
        let hold = || {
            let mut m = pair();
            m.event(Local, Ev::Move, (105, 100), (100, 100), 1000, any);
            let at = m.pos[Remote as usize];
            assert_eq!(
                m.event(Remote, Ev::Down(1), at, at, 1001, any),
                Out::Take(at)
            );
            (m, at)
        };
        // Its release never came, and remote keeps moving. A local click still works.
        let (mut m, at) = hold();
        m.event(Remote, Ev::Move, at, at, 1500, any);
        assert_eq!(
            m.event(Local, Ev::Down(1), at, at, 1501, any),
            Out::Break((105, 100), 1)
        );
        assert_eq!(m.event(Local, Ev::Up(1), at, at, 1502, any), Out::Pass);
        // The next remote click is complete, also when the old release was lost for good.
        assert_eq!(
            m.event(Remote, Ev::Down(1), at, at, 1600, any),
            Out::Take(at)
        );
        assert_eq!(m.event(Remote, Ev::Up(1), at, at, 1601, any), Out::Pass);
        assert_eq!(m.holds(Remote), 0);
        // When it was only late, it must not end the local press.
        let (mut m, at) = hold();
        m.event(Local, Ev::Down(1), at, at, 1501, any);
        assert_eq!(m.event(Remote, Ev::Up(1), at, at, 1502, any), Out::Drop);
        assert_eq!((m.holds(Local), m.holds(Remote)), (1, 0));
        // Windows labels the release as local.
        let (mut m, at) = hold();
        assert_eq!(m.event(Local, Ev::Up(1), at, at, 1501, any), Out::Pass);
        assert_eq!(m.touch(1502), Out::Take((105, 100)));
        // The hook never saw the release, but Windows did.
        let (mut m, _) = hold();
        assert_eq!(m.touch(1501), Out::Drop);
        assert!(m.none_down() && !m.none_down());
        assert_eq!(m.touch(1502), Out::Take((105, 100)));
    }
    #[test]
    fn remote_steps_never_jump_to_the_edge() {
        // Local works on the screen to the left, close to the shared edge.
        let start = || {
            let mut m = Mouse::new((7030, 900));
            m.screen = Some((7040, 0, 9920, 1800));
            m.pos[Remote as usize] = (8500, 900);
            m.event(Local, Ev::Move, (7030, 900), (7029, 900), 1000, any);
            m
        };
        // A small step crosses the edge and is not a position there.
        let mut m = start();
        m.event(Remote, Ev::Move, (7050, 900), (7030, 900), 1001, any);
        assert_eq!(m.pos[Remote as usize], (8520, 900));
        // Remote takes over, and the next step comes before the real pointer arrived.
        let mut m = start();
        assert_eq!(
            m.event(Remote, Ev::Move, (7020, 900), (7030, 900), 2100, any),
            Out::Take((8490, 900))
        );
        assert_eq!(
            m.event(Remote, Ev::Move, (7020, 905), (7030, 900), 2101, any),
            Out::Take((8480, 905))
        );
        assert!(m.astray((7030, 900)) && !m.astray((8480, 905)));
    }
    #[test]
    fn a_window_that_opens_late_belongs_to_who_opened_it() {
        // Remote clicks the taskbar, and the program opens while local is typing.
        let click = Some((Remote, 1000));
        assert_eq!(whose(None, true, click, 2000), Remote);
        assert_eq!(whose(None, false, click, 2000), Remote);
        assert_eq!(whose(None, true, click, 90000), Remote);
        assert_eq!(whose(None, false, click, 90000), Local);
        assert_eq!(whose(None, false, Some((Local, 1000)), 2000), Local);
        // Local switches with Alt+Tab to a window on the remote screen.
        assert_eq!(whose(Some(Local), true, click, 2000), Local);
        assert_eq!(whose(Some(Remote), false, None, 2000), Remote);
    }
    const A: u16 = 65;
    const SHIFT: u16 = 0xa0;
    const CTRL: u16 = 0xa2;
    fn press(user: User, code: u16, down: bool, key: char, direct: bool) -> Press<char> {
        Press {
            user,
            code,
            down,
            key,
            shortcut: false,
            direct,
            settled: true,
        }
    }
    fn code(k: &char) -> (u16, bool) {
        match k {
            '+' => (CTRL, true),
            '-' => (CTRL, false),
            _ => (A, true),
        }
    }
    #[test]
    fn typing_takes_turns_and_keeps_order() {
        let mut k = Keys::new();
        assert_eq!(k.event(press(Local, A, true, 'a', false), 1000), To::Pass);
        assert_eq!(k.event(press(Remote, A, true, 'x', false), 1010), To::Stop);
        assert_eq!(k.next(1000 + GAP - 1), None);
        // Once someone waits, everything stays in order.
        assert_eq!(k.event(press(Local, A, true, 'b', false), 1020), To::Stop);
        assert_eq!(k.event(press(Remote, A, true, 'y', false), 1030), To::Stop);
        let mut now = 1000;
        for (u, c) in [(Remote, 'x'), (Local, 'b'), (Remote, 'y')] {
            now += GAP;
            assert_eq!(k.next(now), Some((u, true)));
            assert_eq!(k.take(now, code), vec![c]);
        }
        assert_eq!(k.event(press(Remote, A, true, 'z', false), now), To::Pass);
        assert_eq!(k.longest, 3 * GAP - 30);
    }
    #[test]
    fn a_held_shortcut_is_not_interrupted_but_a_letter_is() {
        let mut k = Keys::new();
        k.event(press(Local, A, true, 'a', false), 1000);
        k.event(press(Remote, A, true, 'x', false), 1010);
        assert!(k.next(1000 + GAP).is_some());
        let mut k = Keys::new();
        k.event(press(Local, CTRL, true, '+', false), 1000);
        k.event(press(Remote, A, true, 'x', false), 1010);
        assert!(k.next(2900).is_none());
        assert!(k.next(3000).is_some());
    }
    #[test]
    fn direct_typing_never_changes_the_active_window() {
        let mut k = Keys::new();
        for n in 0..20 {
            let now = 1000 + n;
            assert_eq!(k.event(press(Local, A, true, 'a', true), now), To::Pass);
            assert_eq!(
                k.event(press(Remote, SHIFT, true, 's', true), now),
                To::Stop
            );
            assert!(k.holds(Remote, &[SHIFT]) && !k.holds(Local, &[SHIFT]));
            assert_eq!(k.event(press(Remote, A, true, 'X', true), now), To::Direct);
            assert_eq!(k.event(press(Remote, A, false, 'X', true), now), To::Direct);
            assert_eq!(
                k.event(press(Remote, SHIFT, false, 's', true), now),
                To::Stop
            );
            assert_eq!(k.event(press(Local, A, false, 'a', true), now), To::Pass);
        }
        assert!(k.first().is_none() && k.active == Local);
    }
    #[test]
    fn a_shortcut_takes_a_turn_and_brings_its_modifier() {
        let mut k = Keys::new();
        k.event(press(Local, A, true, 'a', true), 1000);
        assert_eq!(
            k.event(press(Remote, CTRL, true, '+', true), 1010),
            To::Stop
        );
        assert!(k.first().is_none());
        let mut c = press(Remote, A, true, 'c', true);
        c.shortcut = true;
        assert_eq!(k.event(c, 1020), To::Stop);
        assert!(k.take_direct(1030).is_none());
        assert_eq!(
            k.event(press(Remote, CTRL, false, '-', true), 1040),
            To::Stop
        );
        assert_eq!(k.next(1000 + GAP), Some((Remote, true)));
        assert_eq!(k.take(1000 + GAP, code), vec!['+', 'c', '-']);
        // Released, so it does not block the other person.
        assert!(k.held[Remote as usize].is_empty());
    }
    #[test]
    fn a_click_by_the_other_person_does_not_leak_a_letter() {
        let mut k = Keys::new();
        assert_eq!(k.event(press(Local, A, true, 'a', true), 1000), To::Pass);
        // Remote clicks. Until Windows has finished, nobody knows who gets the key.
        let mut b = press(Local, A, true, 'b', true);
        b.settled = false;
        assert_eq!(k.event(b, 1010), To::Stop);
        k.active = Remote;
        assert_eq!(k.take_direct(1100), Some((Local, vec!['b'])));
        assert_eq!(k.event(press(Local, A, false, 'b', true), 1110), To::Direct);
        assert_eq!(k.event(press(Remote, A, true, 'x', true), 1120), To::Pass);
    }
    #[test]
    fn a_release_follows_its_press_after_a_change() {
        let mut k = Keys::new();
        k.event(press(Local, SHIFT, true, 's', true), 1000);
        k.active = Remote;
        assert_eq!(
            k.event(press(Local, SHIFT, false, 's', true), 1100),
            To::Pass
        );
        assert!(k.held[Local as usize].is_empty());
    }
}
