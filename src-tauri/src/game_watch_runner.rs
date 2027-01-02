//! The game watcher's background loop. While the switch is on it listens
//! for Counter-Strike 2 and Dota 2 on the loopback port, saves each finished
//! match and posts its recap to Pulse, and follows World of Warcraft's
//! combat logs for key and boss cards. Path of Exile, Elite Dangerous and
//! Minecraft get a recap when a session ends, and Rocket League one per
//! match. Switching off frees the port.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use nyx_core::battlenet as bnet;
use nyx_core::game_watch::{self as gw, EventKind, MatchNews, MatchTracker, WatchEvent};
use nyx_core::game_watch_elite as elite;
use nyx_core::game_watch_gsi::{GsiEvent, GsiGame, GsiServer, GsiToken, GSI_PORT};
use nyx_core::game_watch_minecraft as mc;
use nyx_core::game_watch_poe as poe;
use nyx_core::game_watch_rl as rl;
use nyx_core::game_watch_store::{self as store, MatchRecord};
use nyx_core::game_watch_wow::{newest_combat_log, WowSession, WowWatcher};
use nyx_core::UpdateCard;

const EVERY: Duration = Duration::from_secs(2);
/// Events held between two looks.
const QUEUE: usize = 256;
/// A match with no event for this long was left unfinished.
const MATCH_GAP_MS: u64 = 30 * 60_000;
/// A combat log quiet for this long ends the WoW session.
const WOW_QUIET_MS: u64 = 30 * 60_000;
const WOW_SCAN_MS: u64 = 5 * 60_000;
const WOW_SAMPLE_MS: u64 = 10_000;
/// Reads of one combat log per look, each at most `READ_CAP` bytes.
const WOW_READS: usize = 16;

static RUNNER: Mutex<Option<Runner>> = Mutex::new(None);

fn runner() -> MutexGuard<'static, Option<Runner>> {
    RUNNER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start the loop for the app's config folder.
pub fn start(config_dir: PathBuf) {
    *runner() = Some(Runner {
        rl_port: Some(rl::PORT),
        ..Runner::new(config_dir, GSI_PORT)
    });
    let _ = std::thread::Builder::new()
        .name("game-watch".into())
        .spawn(|| loop {
            let now = nyx_core::now_ms();
            // The folder scan runs outside the lock, so the switch never waits on it.
            let due = runner()
                .as_mut()
                .is_some_and(|r| r.follow() && r.scan_due(now));
            let found = due.then(|| (wow_logs(), other_logs()));
            if let Some(r) = runner().as_mut() {
                if let Some((wow, others)) = found {
                    r.set_wow(wow, now);
                    r.set_others(others, now);
                }
                r.step(now);
            }
            std::thread::sleep(EVERY);
        });
}

/// Follow a switch change at once. Returns why the listener can't start.
pub(super) fn follow(config_dir: &Path) -> Option<String> {
    let mut held = runner();
    let r = held.as_mut().filter(|r| r.dir == config_dir)?;
    r.follow();
    r.problem.clone()
}

/// The combat log folder of every installed WoW version.
fn wow_logs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for g in bnet::detect().iter().filter(|g| g.is_wow()) {
        for f in bnet::wow_flavors(&g.install) {
            let dir = f.dir(&g.install).join("Logs");
            if !out.contains(&dir) {
                out.push(dir);
            }
        }
    }
    out
}

fn other_logs() -> Vec<(Other, PathBuf)> {
    let steam = nyx_core::steam::detect_root();
    let mut out = Vec::new();
    if let Some(root) = &steam {
        for g in poe::PoeGame::ALL {
            if let Some(dir) = poe::find_install(root, g) {
                out.push((Other::Poe(g), poe::logs_dir(&dir)));
            }
        }
    }
    out.extend(elite::find_journal(steam.as_deref()).map(|d| (Other::Elite, d)));
    if let Some(home) = nyx_core::user_home() {
        out.extend(
            mc::log_dirs(&home)
                .into_iter()
                .map(|d| (Other::Minecraft, d)),
        );
    }
    out
}

fn processes() -> Vec<(String, String)> {
    #[cfg(target_os = "linux")]
    let procs = nyx_desktop::game_guard::processes().unwrap_or_default();
    #[cfg(not(target_os = "linux"))]
    let procs: Vec<(String, String)> = nyx_desktop::game_guard::running_names()
        .into_iter()
        .map(|n| (n, String::new()))
        .collect();
    procs
}

fn steam_game(procs: &[(String, String)]) -> Option<u32> {
    #[cfg(windows)]
    if let Some(id) = nyx_desktop::game_guard::steam_running_app() {
        return Some(id);
    }
    nyx_core::game_companion::running_from_cmdlines(procs)
}

fn named(procs: &[(String, String)], prefix: &str) -> bool {
    procs
        .iter()
        .any(|(n, _)| n.to_ascii_lowercase().starts_with(prefix))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Other {
    Poe(poe::PoeGame),
    Elite,
    Minecraft,
}

impl Other {
    fn watch(self, dir: &Path, now: u64) -> Watch {
        let dir = dir.to_path_buf();
        // The first read only marks where the log ends now.
        match self {
            Other::Poe(g) => {
                let mut w = poe::PoeWatcher::new(dir, g);
                let _ = w.poll(now);
                Watch::Poe(g, Box::new(w))
            }
            Other::Elite => {
                let mut w = elite::EliteWatcher::new(dir);
                let _ = w.poll(now);
                Watch::Elite(Box::new(w))
            }
            Other::Minecraft => {
                let mut w = mc::McWatcher::new(vec![dir]);
                let _ = w.poll();
                Watch::Minecraft(w)
            }
        }
    }

    fn log(self, dir: &Path) -> Option<PathBuf> {
        match self {
            Other::Poe(_) => poe::newest_client_log(dir),
            Other::Elite => elite::newest_journal(dir),
            Other::Minecraft => mc::latest_log(dir),
        }
    }

    fn running(self, procs: &[(String, String)], steam: Option<u32>) -> bool {
        match self {
            Other::Poe(g) => steam == Some(g.app_id()) || named(procs, "pathofexile"),
            Other::Elite => steam == Some(elite::APP_ID) || named(procs, "elitedangerous"),
            Other::Minecraft => false,
        }
    }
}

enum Watch {
    Poe(poe::PoeGame, Box<poe::PoeWatcher>),
    Elite(Box<elite::EliteWatcher>),
    Minecraft(mc::McWatcher),
}

/// One log of a game whose session ends in a recap.
struct OtherLog {
    game: Other,
    dir: PathBuf,
    watch: Watch,
    seen: Option<(PathBuf, u64)>,
    active_ms: u64,
    up: bool,
}

impl OtherLog {
    fn new(game: Other, dir: PathBuf, now: u64) -> Self {
        Self {
            game,
            watch: game.watch(&dir, now),
            seen: Self::mark(game, &dir),
            dir,
            active_ms: now,
            up: false,
        }
    }

    fn mark(game: Other, dir: &Path) -> Option<(PathBuf, u64)> {
        let path = game.log(dir)?;
        let len = std::fs::metadata(&path).ok()?.len();
        Some((path, len))
    }

    /// `up` is whether the game runs, when that was just looked at.
    fn poll(&mut self, now: u64, up: Option<bool>) -> Vec<UpdateCard> {
        let mark = Self::mark(self.game, &self.dir);
        if mark != self.seen {
            self.seen = mark;
            self.active_ms = now;
        }
        let closed = up.is_some_and(|up| std::mem::replace(&mut self.up, up) && !up);
        let over = closed || now.saturating_sub(self.active_ms) >= WOW_QUIET_MS;
        let card = match &mut self.watch {
            Watch::Minecraft(w) => {
                return w.poll().iter().map(|s| mc::session_card(s, now)).collect();
            }
            Watch::Poe(g, w) => {
                let _ = w.poll(now);
                (over && !w.session().is_empty())
                    .then(|| poe::session_card(g.name(), w.session(), now))
            }
            Watch::Elite(w) => {
                let _ = w.poll(now);
                (over && !w.session().is_empty()).then(|| elite::session_card(w.session(), now))
            }
        };
        if over {
            self.watch = self.game.watch(&self.dir, now);
            self.active_ms = now;
        }
        card.into_iter().collect()
    }
}

#[derive(Default)]
struct RocketLeague {
    client: rl::RlClient,
    tracker: rl::RlTracker,
    tried_ms: Option<u64>,
}

impl RocketLeague {
    fn poll(&mut self, now: u64, port: u16, running: impl FnOnce() -> bool) -> Vec<UpdateCard> {
        if !self.client.connected() {
            if self
                .tried_ms
                .is_some_and(|at| now.saturating_sub(at) < WOW_SAMPLE_MS)
            {
                return Vec::new();
            }
            self.tried_ms = Some(now);
            if !running() || !self.client.connect(port) {
                return Vec::new();
            }
            self.tracker = rl::RlTracker::default();
        }
        self.client
            .read()
            .iter()
            .filter_map(rl::parse_message)
            .filter_map(|m| self.tracker.take(m))
            .map(|m| rl::match_card(&m, now))
            .collect()
    }
}

fn slug(game: GsiGame) -> &'static str {
    match game {
        GsiGame::Cs2 => "cs2",
        GsiGame::Dota2 => "dota2",
    }
}

#[derive(Default)]
struct Match {
    tracker: MatchTracker,
    events: Vec<WatchEvent>,
}

struct Feed {
    _server: GsiServer,
    events: Receiver<GsiEvent>,
    matches: [Match; 2],
}

struct WowLog {
    dir: PathBuf,
    watcher: WowWatcher,
    session: WowSession,
    seen: Option<(PathBuf, u64)>,
    backlog: u64,
    active_ms: u64,
}

impl WowLog {
    fn new(dir: PathBuf, now: u64) -> Self {
        let mut watcher = WowWatcher::new(dir.clone());
        // The first read only marks where the log ends now.
        let _ = watcher.poll(now);
        Self {
            seen: Self::mark(&dir),
            watcher,
            session: WowSession::default(),
            backlog: 0,
            active_ms: now,
            dir,
        }
    }

    fn mark(dir: &Path) -> Option<(PathBuf, u64)> {
        let path = newest_combat_log(dir)?;
        let len = std::fs::metadata(&path).ok()?.len();
        Some((path, len))
    }

    fn poll(&mut self, now: u64) -> Vec<UpdateCard> {
        let mut cards = Vec::new();
        let mark = Self::mark(&self.dir);
        if mark != self.seen {
            let before = match (&self.seen, &mark) {
                (Some((a, n)), Some((b, m))) if a == b && m >= n => *n,
                _ => 0,
            };
            self.backlog += mark.as_ref().map_or(0, |(_, n)| n - before);
            self.seen = mark;
            self.active_ms = now;
        }
        // A log that can't be read now is tried again on the next look.
        let reads = if self.backlog > 0 { WOW_READS } else { 1 };
        for _ in 0..reads {
            for e in self.watcher.poll(now).unwrap_or_default() {
                cards.extend(self.session.take(&e));
            }
        }
        self.backlog = self
            .backlog
            .saturating_sub(reads as u64 * nyx_core::game_watch_wow::READ_CAP);
        if now.saturating_sub(self.active_ms) >= WOW_QUIET_MS {
            cards.extend(self.session.close(now));
        }
        cards
    }
}

struct Runner {
    dir: PathBuf,
    port: u16,
    feed: Option<Feed>,
    problem: Option<String>,
    wow: Vec<WowLog>,
    others: Vec<OtherLog>,
    rl: RocketLeague,
    rl_port: Option<u16>,
    scanned_ms: Option<u64>,
    sampled_ms: u64,
    wow_up: bool,
}

impl Runner {
    fn new(dir: PathBuf, port: u16) -> Self {
        Self {
            dir,
            port,
            feed: None,
            problem: None,
            wow: Vec::new(),
            others: Vec::new(),
            rl: RocketLeague::default(),
            rl_port: None,
            scanned_ms: None,
            sampled_ms: 0,
            wow_up: false,
        }
    }

    /// Bring the listener in line with the switch.
    fn follow(&mut self) -> bool {
        if !super::is_on(&self.dir) {
            self.feed = None;
            self.problem = None;
            self.wow.clear();
            self.others.clear();
            self.rl = RocketLeague::default();
            self.scanned_ms = None;
            self.wow_up = false;
            return false;
        }
        if self.feed.is_none() {
            let (tx, events) = sync_channel(QUEUE);
            let started = GsiToken::load_or_create(&self.dir)
                .and_then(|t| GsiServer::start(self.port, t, tx).map_err(|e| e.to_string()));
            match started {
                Ok(server) => {
                    self.problem = None;
                    self.feed = Some(Feed {
                        _server: server,
                        events,
                        matches: Default::default(),
                    });
                }
                Err(why) => self.problem = Some(why),
            }
        }
        true
    }

    fn step(&mut self, now: u64) {
        if !self.follow() {
            return;
        }
        let mut cards = Vec::new();
        if let Some(feed) = self.feed.as_mut() {
            for GsiEvent { game, event } in feed.events.try_iter() {
                let m = &mut feed.matches[usize::from(game == GsiGame::Dota2)];
                cards.extend(take(&self.dir, game, m, event));
            }
        }
        cards.extend(self.step_logs(now));
        if let Some(port) = self.rl_port {
            cards.extend(self.rl.poll(now, port, || {
                let procs = processes();
                steam_game(&procs) == Some(rl::APP_ID) || named(&procs, "rocketleague")
            }));
        }
        for card in cards {
            if let Err(e) = crate::pulse::add_post(&self.dir, card) {
                eprintln!("game watch: {e}");
            }
        }
    }

    fn scan_due(&self, now: u64) -> bool {
        self.scanned_ms
            .is_none_or(|at| now.saturating_sub(at) >= WOW_SCAN_MS)
    }

    fn set_wow(&mut self, found: Vec<PathBuf>, now: u64) {
        if !super::is_on(&self.dir) {
            return;
        }
        self.scanned_ms = Some(now);
        self.wow.retain(|w| found.contains(&w.dir));
        for dir in found {
            if !self.wow.iter().any(|w| w.dir == dir) {
                self.wow.push(WowLog::new(dir, now));
            }
        }
    }

    fn set_others(&mut self, found: Vec<(Other, PathBuf)>, now: u64) {
        if !super::is_on(&self.dir) {
            return;
        }
        self.others
            .retain(|o| found.iter().any(|(g, d)| *g == o.game && *d == o.dir));
        for (game, dir) in found {
            if !self.others.iter().any(|o| o.game == game && o.dir == dir) {
                self.others.push(OtherLog::new(game, dir, now));
            }
        }
    }

    fn step_logs(&mut self, now: u64) -> Vec<UpdateCard> {
        if self.wow.is_empty() && self.others.is_empty() {
            return Vec::new();
        }
        let mut closed = false;
        let mut sample = None;
        if now.saturating_sub(self.sampled_ms) >= WOW_SAMPLE_MS {
            self.sampled_ms = now;
            let procs = processes();
            let up = bnet::wow_running(&procs).is_some();
            closed = self.wow_up && !up;
            self.wow_up = up;
            let steam = steam_game(&procs);
            sample = Some((procs, steam));
        }
        let mut cards = Vec::new();
        for o in &mut self.others {
            let up = sample.as_ref().map(|(p, s)| o.game.running(p, *s));
            cards.extend(o.poll(now, up));
        }
        for w in &mut self.wow {
            cards.extend(w.poll(now));
            if closed {
                cards.extend(w.session.close(now));
            }
        }
        cards
    }
}

/// One event of a match. Its end saves the timeline, moves matching goals
/// and returns the recap card.
fn take(dir: &Path, game: GsiGame, m: &mut Match, event: WatchEvent) -> Option<UpdateCard> {
    if m.events
        .last()
        .is_some_and(|last| event.at_ms.saturating_sub(last.at_ms) >= MATCH_GAP_MS)
    {
        *m = Match::default();
    }
    let end = matches!(event.kind, EventKind::MatchEnd { .. });
    let at = event.at_ms;
    let news = m.tracker.take(event.clone());
    let ended = news.into_iter().find_map(|n| match n {
        MatchNews::End { recap, pointers } => Some((recap, pointers)),
        MatchNews::Pointer(_) => None,
    });
    if end && ended.is_none() {
        return None;
    }
    m.events.push(event);
    let (recap, pointers) = ended?;
    let events = std::mem::take(&mut m.events);
    let record = MatchRecord {
        game: slug(game).into(),
        started_ms: events.first().map_or(at, |e| e.at_ms),
        ended_ms: at,
        events,
    };
    if let Err(e) = store::save_match(dir, &record, at) {
        eprintln!("game watch: {e}");
    }
    let won = recap.won > recap.lost;
    let _ = nyx_core::objectives::change(dir, |o| {
        nyx_core::objectives::match_finished(o, game.name(), won, recap.kills, at)
    });
    Some(gw::recap_card(game.name(), &recap, &pointers, at))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("game-runner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("steam")).unwrap();
        d
    }

    fn switch(d: &Path, on: bool, port: u16) -> String {
        crate::game_watch::set(d, on, Some(&d.join("steam")), port)
            .unwrap()
            .note
    }

    fn post(d: &Path, port: u16, phase: &str, round: u32, state: &str, kills: u32) {
        let token = std::fs::read_to_string(d.join(nyx_core::game_watch_gsi::TOKEN_FILE)).unwrap();
        let body = serde_json::json!({
            "auth": { "token": token },
            "provider": { "appid": 730 },
            "map": { "phase": phase, "round": round, "team_ct": { "score": 13 }, "team_t": { "score": 9 } },
            "round": { "phase": state, "win_team": "CT" },
            "player": { "team": "CT", "match_stats": { "kills": kills, "deaths": 0 } },
        })
        .to_string();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(
            s,
            "POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    }

    fn titles(d: &Path) -> Vec<String> {
        crate::pulse::cards(d)
            .unwrap()
            .into_iter()
            .map(|c| c.title)
            .collect()
    }

    fn step() {
        runner().as_mut().unwrap().step(nyx_core::now_ms());
    }

    /// The app's one runner is global, so one test owns it.
    #[test]
    fn a_finished_match_is_saved_and_posted_once_and_off_frees_the_port() {
        let d = dir("match");
        let holder = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = holder.local_addr().unwrap().port();
        *runner() = Some(Runner::new(d.clone(), port));

        let note = switch(&d, true, port);
        assert!(note.contains("Another app is already using port"), "{note}");
        switch(&d, false, port);
        drop(holder);

        switch(&d, true, port);
        post(&d, port, "live", 21, "freezetime", 4);
        post(&d, port, "live", 21, "live", 4);
        post(&d, port, "live", 21, "over", 6);
        post(&d, port, "gameover", 22, "over", 6);
        post(&d, port, "gameover", 22, "over", 6);
        step();
        step();

        let saved = store::list_matches(&d, "cs2");
        assert_eq!(saved.len(), 1);
        let rec = store::load_match(&saved[0].1).unwrap();
        assert_eq!(
            rec.events.last().unwrap().kind,
            EventKind::MatchEnd { won: 13, lost: 9 }
        );
        assert_eq!(titles(&d), ["Counter-Strike 2 match: won 13-9"]);

        switch(&d, false, port);
        assert!(TcpListener::bind(("127.0.0.1", port)).is_ok());
        *runner() = None;
        let _ = std::fs::remove_dir_all(&d);
    }

    fn append(log: &Path, line: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        writeln!(f, "{line}").unwrap();
    }

    #[test]
    fn other_games_post_one_recap_when_a_session_ends() {
        let d = dir("others");
        switch(&d, true, 0);
        let mut r = Runner::new(d.clone(), 0);
        let now = nyx_core::now_ms();
        let logs = d.join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let client = logs.join("Client.txt");
        let journal = logs.join("Journal.2027-01-02T020000.01.log");
        let latest = logs.join("latest.log");
        let entered = "2027/01/02 02:00:00 123456789 cff94598 [INFO Client 1234] : You have entered The Coast.";
        let jump = r#"{ "timestamp":"2027-01-02T02:00:00Z", "event":"FSDJump", "StarSystem":"Lave", "JumpDist":8.25 }"#;
        append(&client, entered);
        append(&journal, jump);
        append(&latest, "[01:00:00] [Render thread/INFO]: Stopping!");
        r.set_others(
            [
                Other::Poe(poe::PoeGame::Poe1),
                Other::Elite,
                Other::Minecraft,
            ]
            .map(|g| (g, logs.clone()))
            .to_vec(),
            now,
        );
        r.step(now);

        append(&client, entered);
        append(&journal, jump);
        append(
            &latest,
            "[02:00:00] [Render thread/INFO]: Setting user: Testcrafter",
        );
        append(
            &latest,
            "[02:00:01] [Server thread/INFO]: Testcrafter has made the advancement [Stone Age]",
        );
        r.step(now + 2_000);
        assert!(titles(&d).is_empty());
        append(&latest, "[02:05:00] [Render thread/INFO]: Stopping!");
        r.step(now + 4_000);
        assert_eq!(
            titles(&d),
            ["Minecraft: Java Edition session: 1 advancement"]
        );

        // Closing the game ends its session at once.
        assert!(r.others[0].poll(now + 5_000, Some(true)).is_empty());
        let card = r.others[0].poll(now + 6_000, Some(false));
        assert_eq!(card[0].title, "Path of Exile session");

        r.step(now + 4_000 + WOW_QUIET_MS);
        r.step(now + 6_000 + 2 * WOW_QUIET_MS);
        let mut all = titles(&d);
        all.sort();
        assert_eq!(
            all,
            [
                "Elite Dangerous session: 1 jump",
                "Minecraft: Java Edition session: 1 advancement"
            ]
        );
        switch(&d, false, 0);
        r.step(now + 8_000 + 2 * WOW_QUIET_MS);
        assert!(r.others.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_rocket_league_match_posts_one_card() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut w = RocketLeague::default();
        assert!(w.poll(0, port, || false).is_empty());
        assert!(!w.client.connected());
        assert!(w.poll(WOW_SAMPLE_MS, port, || true).is_empty());
        assert!(w.client.connected());
        let (mut game, _) = listener.accept().unwrap();
        let state = r#"{"Event":"UpdateState","Data":{"MatchGuid":"G1","Players":[{"Name":"Testdriver","PrimaryId":"Steam|1|0","Shortcut":1,"TeamNum":0,"Score":640,"Goals":2,"Shots":5,"Assists":1,"Saves":3,"Touches":20,"Demos":1}],"Game":{"Teams":[{"Name":"Blue","TeamNum":0,"Score":3},{"Name":"Orange","TeamNum":1,"Score":1}],"TimeSeconds":120,"bOvertime":false,"Arena":"Stadium_P","bHasTarget":true,"Target":{"Name":"Testdriver","Shortcut":1,"TeamNum":0}}}}"#;
        let end = r#"{"Event":"MatchEnded","Data":{"MatchGuid":"G1","WinnerTeamNum":0}}"#;
        write!(game, "{state}{end}{end}").unwrap();
        let mut cards = Vec::new();
        for _ in 0..200 {
            cards.extend(w.poll(WOW_SAMPLE_MS + 1, port, || true));
            if !cards.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let titles: Vec<_> = cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["Rocket League match: won 3-1"]);
    }

    #[test]
    fn a_boss_kill_in_the_combat_log_posts_one_card() {
        let d = dir("wow");
        let logs = d.join("Logs");
        std::fs::create_dir_all(&logs).unwrap();
        let log = logs.join("WoWCombatLog-010227_020000.txt");
        let line = |body: &str| {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
                .unwrap();
            writeln!(f, "1/2/2027 02:00:00.0000-6  {body}").unwrap();
        };
        line(r#"ENCOUNTER_END,2900,"Old Boss",16,20,1,1000"#);
        switch(&d, true, 0);
        let mut r = Runner::new(d.clone(), 0);
        let now = nyx_core::now_ms();
        r.set_wow(vec![logs], now);
        r.step(now);
        assert!(titles(&d).is_empty(), "an old session isn't replayed");

        line(r#"ENCOUNTER_START,2902,"Gorvath",16,20,2657"#);
        line(r#"ENCOUNTER_END,2902,"Gorvath",16,20,1,120000"#);
        r.step(now + 2_000);
        r.step(now + 4_000);
        assert_eq!(titles(&d), ["Killed Gorvath (Mythic) on the first pull"]);

        line(r#"ENCOUNTER_START,2903,"Skrix",16,20,2657"#);
        line(r#"ENCOUNTER_END,2903,"Skrix",16,20,0,60000"#);
        r.step(now + 6_000);
        assert_eq!(titles(&d).len(), 1);
        r.step(now + 6_000 + WOW_QUIET_MS);
        assert_eq!(titles(&d).len(), 2);

        switch(&d, false, 0);
        r.step(now + 8_000 + WOW_QUIET_MS);
        assert!(r.wow.is_empty() && r.feed.is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}
