//! Cabin organs: greet, room, passenger, presence, redirect.

use crate::attach::bound_scan;
use crate::chat_view::is_workload_user;
use crate::goal::is_auto_continue_prompt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidThoughtGreet {
    pub goal: Option<String>,
    pub last_fail: Option<String>,
    pub rewind_job_id: Option<String>,
    pub dream_prompt: String,
}

pub fn greet_from_last_job(
    goal: Option<&str>,
    receipts: &[(String, bool)],
    rewind_job_id: Option<&str>,
) -> MidThoughtGreet {
    let fail = receipts
        .iter()
        .rev()
        .find(|(_, ok)| !*ok)
        .map(|(s, _)| s.clone());
    let ok_bits: Vec<&str> = receipts
        .iter()
        .filter(|(_, ok)| *ok)
        .map(|(s, _)| s.as_str())
        .take(6)
        .collect();
    let dream_prompt = [
        "Cinematic night-shift memory of a Linux desktop,".into(),
        goal.map(|g| format!("goal: {g},")).unwrap_or_default(),
        if ok_bits.is_empty() {
            "quiet night,".into()
        } else {
            format!("worked: {},", ok_bits.join("; "))
        },
        fail.as_ref()
            .map(|f| format!("then failed: {f},"))
            .unwrap_or_else(|| "finished clean,".into()),
        "Grok's hands on the Arch desk, no faces, 1080p, living wallpaper.".into(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    MidThoughtGreet {
        goal: goal.map(|s| s.to_string()),
        last_fail: fail,
        rewind_job_id: rewind_job_id.map(|s| s.to_string()),
        dream_prompt,
    }
}

/// Host/computer receipt bodies from this thread, oldest first.
pub fn thread_host_receipts(messages: &[(String, String)]) -> Vec<String> {
    thread_host_receipts_from(messages.iter().map(|(r, c)| (r.as_str(), c.as_str())))
}

/// Same scan without cloning an 8MB transcript onto the UI thread.
pub fn thread_host_receipts_from<'a, I>(messages: I) -> Vec<String>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    messages
        .into_iter()
        .filter(|(role, content)| {
            *role == "user"
                && (content.trim_start().starts_with("HOST_RESULT")
                    || content.trim_start().starts_with("COMPUTER_RESULT"))
        })
        .map(|(_, content)| {
            content
                .lines()
                .skip(1)
                .collect::<Vec<_>>()
                .join("\n")
                .chars()
                .take(160)
                .collect()
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomPlan {
    pub slug: String,
    pub project_rel: String,
    pub workspace: String,
    pub host_script: String,
}

pub fn plan_room(utterance: &str, home: &str) -> RoomPlan {
    let u = utterance.trim();
    let stripped = u.trim_start_matches(|_c| false).to_string();
    let stripped = strip_stage_prefix(&stripped);
    let slug = slugify(if stripped.is_empty() { "lab" } else { stripped });
    // Whole words, so `docker` or `doctor` get a room of their own.
    let docs_only = {
        let l = u.to_ascii_lowercase();
        let words: Vec<&str> = l.split(|c: char| !c.is_ascii_alphanumeric()).collect();
        let has = |names: &[&str]| words.iter().any(|w| names.contains(w));
        has(&["doc", "docs", "documentation"]) && !has(&["flash", "lab", "firmware", "code"])
    };
    let workspace = if docs_only {
        "docs".into()
    } else {
        slug.clone()
    };
    let root = format!(
        "{}/{}/{}",
        home.trim_end_matches('/'),
        crate::brand::WORK_DIR_NAME,
        workspace
    );
    let quoted = sh_single(&root);
    let script = format!(
        "mkdir -p {quoted} && command -v hyprctl >/dev/null && hyprctl dispatch workspace name:{workspace} || true && command -v qdbus >/dev/null && qdbus org.kde.KWin /KWin org.kde.KWin.showDesktop false || true"
    );
    RoomPlan {
        slug,
        project_rel: format!("{}/{workspace}", crate::brand::WORK_DIR_NAME),
        workspace,
        host_script: script,
    }
}

fn strip_stage_prefix(s: &str) -> &str {
    let l = s.to_ascii_lowercase();
    for p in [
        "make this a ",
        "make this an ",
        "make this the ",
        "make this ",
        "set up a ",
        "set up an ",
        "set up the ",
        "set up ",
        "stage a ",
        "stage an ",
        "stage the ",
        "stage ",
    ] {
        if l.starts_with(p) {
            return s[p.len()..].trim();
        }
    }
    s
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_ascii_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let s = out.trim_matches('-');
    let s: String = s.chars().take(40).collect();
    if s.is_empty() {
        "room".into()
    } else if is_windows_device_name(&s) {
        // `nul` or `com1` can't be a folder on Windows.
        format!("{s}-room")
    } else {
        s
    }
}

fn is_windows_device_name(s: &str) -> bool {
    matches!(s, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|p| {
            s.strip_prefix(p)
                .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
        })
}

fn sh_single(s: &str) -> String {
    format!("'{}'", s.replace('\'', r#"'"'"'"#))
}

pub fn passenger_label(autonomy: u8) -> &'static str {
    match autonomy {
        0 => "You drive",
        1 => "Lane keep",
        2 => "Suggest",
        3 => "Supervised",
        4 => "Night / Dispatch",
        _ => "Lane keep",
    }
}

pub fn on_wheel_grab(running: bool) -> (bool, bool) {
    (running, running)
}

pub const PRESENCE_RING_MS: u64 = 10 * 60 * 1000;

pub fn presence_should_stream(job_running: bool, previewing: bool) -> bool {
    job_running || previewing
}

pub fn should_keep_frame(ts: u64, now: u64, max_ms: u64) -> bool {
    now.saturating_sub(ts) <= max_ms && ts <= now.saturating_add(1000)
}

pub fn presence_orb_state(voice: &str, previewing: bool) -> &'static str {
    if voice == "hands" || previewing {
        "hands"
    } else {
        match voice {
            "listening" => "listening",
            "speaking" => "speaking",
            _ => "idle",
        }
    }
}

pub fn redirect_prompt(prev_user: &str, next: &str) -> String {
    format!("New direction: {next}\n\n(Previous ask: {prev_user})")
}

pub fn last_user_scan<'a, I>(messages: I) -> Option<String>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
    I::IntoIter: DoubleEndedIterator,
{
    messages
        .into_iter()
        .rev()
        .find(|(r, c)| *r == "user" && !is_workload_user(c) && !is_auto_continue_prompt(c))
        .map(|(_, c)| bound_scan(c).into_owned())
}

pub fn last_user_text(messages: &[(String, String)]) -> Option<String> {
    last_user_scan(messages.iter().map(|(r, c)| (r.as_str(), c.as_str())))
}

/// Local wall-clock fields as the OS reports them. `weekday` is 0 = Sunday, like `date +%w`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WallClock {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub weekday: u16,
    pub hour: u16,
    pub minute: u16,
}

/// What `date <fmt>` prints for the two formats the cabin asks for (`+%w %H %M`, `+%F`).
/// Windows has no `date` binary, so the cabin fills these from the OS clock instead.
/// Any other format is empty, the same as a failed `date`.
pub fn date_out_from(fmt: &str, wall: WallClock) -> String {
    match fmt {
        "+%w %H %M" => format!("{} {:02} {:02}", wall.weekday, wall.hour, wall.minute),
        "+%F" => format!("{:04}-{:02}-{:02}", wall.year, wall.month, wall.day),
        _ => String::new(),
    }
}

pub fn parse_local_clock(date_out: &str, now_ms: u64) -> Option<LocalClock> {
    let mut bits = date_out.split_whitespace();
    let weekday = bits.next()?.parse::<u8>().ok()?;
    let hour = bits.next()?.parse::<u32>().ok()?;
    let minute = bits.next()?.parse::<u32>().ok()?;
    Some(LocalClock {
        now_ms,
        weekday: weekday.min(6),
        hour: hour.min(23),
        minute: minute.min(59),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalClock {
    pub now_ms: u64,
    pub weekday: u8,
    pub hour: u32,
    pub minute: u32,
}

impl LocalClock {
    /// The local wall clock at `now_ms` for a UTC offset in minutes.
    /// 1 Jan 1970 was a Thursday.
    pub fn at_offset(now_ms: u64, offset_min: i32) -> Self {
        let local = (now_ms / 60_000) as i64 + i64::from(offset_min);
        let (day, tod) = (local.div_euclid(1440), local.rem_euclid(1440));
        Self {
            now_ms,
            weekday: (day + 4).rem_euclid(7) as u8,
            hour: (tod / 60) as u32,
            minute: (tod % 60) as u32,
        }
    }

    pub fn hm(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// Minutes east of UTC this clock reads at, in 15-minute steps. The
    /// hour and minute alone leave the day open (22:00 local at 08:00 UTC is
    /// UTC-10 or UTC+14), so the weekday (Sunday 0) picks the offset.
    pub fn utc_offset_min(&self) -> i32 {
        let guess = crate::pulse_writer::utc_offset_min(self.hour, self.minute, self.now_ms);
        [guess, guess - 1440, guess + 1440]
            .into_iter()
            .filter(|o| (-720..=840).contains(o))
            .find(|&o| {
                let day = ((self.now_ms / 60_000) as i64 + i64::from(o)).div_euclid(1440);
                (day + 4).rem_euclid(7) == i64::from(self.weekday % 7)
            })
            .unwrap_or(guess)
    }
}

pub fn quiet_hours_active(now_hm: &str, start: &str, end: &str) -> bool {
    let Some(now) = hm_min(now_hm) else {
        return false;
    };
    let Some(s) = hm_min(start) else {
        return false;
    };
    let Some(e) = hm_min(end) else {
        return false;
    };
    if s == e {
        return false;
    }
    if s < e {
        now >= s && now < e
    } else {
        now >= s || now < e
    }
}

/// The top bar's chip while quiet hours are on now: "Quiet until 07:00".
/// `None` outside the window, or with no window (start equal to end).
pub fn quiet_until_chip(now_hm: &str, start: &str, end: &str) -> Option<String> {
    quiet_hours_active(now_hm, start, end).then(|| format!("Quiet until {end}"))
}

pub fn hm_min(hm: &str) -> Option<u32> {
    let mut p = hm.trim().split(':');
    let h = p.next()?.parse::<u32>().ok()?;
    let m = p.next().unwrap_or("0").parse::<u32>().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

pub fn daily_units_blocked(used: u32, cap: u32) -> bool {
    cap > 0 && used >= cap
}

/// A clock typed into Settings. Nonsense keeps what the cabin already had rather than
/// silently turning quiet hours off. An hour alone is not a clock — `7` must not become
/// 07:00 and move the window.
pub fn normalize_hm(text: &str, fallback: &str) -> String {
    let t = text.trim();
    if !t.contains(':') {
        return fallback.trim().to_string();
    }
    match hm_min(t) {
        Some(min) => format!("{:02}:{:02}", min / 60, min % 60),
        None => fallback.trim().to_string(),
    }
}

/// A cap typed into Settings. `0` means no cap; anything unreadable keeps the old cap.
pub fn cap_from_text(text: &str, fallback: u32) -> u32 {
    let t = text.trim();
    if t.is_empty() {
        return fallback;
    }
    t.parse::<u32>().unwrap_or(fallback)
}

/// "40 a day" / "no cap" — what a cap field means once it is saved.
pub fn cap_label(cap: u32, unit: &str) -> String {
    if cap == 0 {
        format!("no cap on {unit}")
    } else {
        format!("{cap} {unit}")
    }
}

/// Preset quiet-hour windows for the Settings dropdown. Start and end equal is off.
pub const QUIET_HOURS_WINDOWS: &[(&str, &str)] = &[
    ("00:00", "00:00"),
    ("21:00", "07:00"),
    ("22:00", "07:00"),
    ("23:00", "07:00"),
    ("00:00", "06:00"),
];

pub fn quiet_hours_choice_label(start: &str, end: &str) -> String {
    if start == end {
        "Off".into()
    } else {
        format!("{start}–{end}")
    }
}

/// Dropdown rows: presets, plus the live window when it is not already a preset.
pub fn quiet_hours_menu(start: &str, end: &str) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = QUIET_HOURS_WINDOWS
        .iter()
        .map(|(s, e)| (quiet_hours_choice_label(s, e), (*s).into(), (*e).into()))
        .collect();
    if !out.iter().any(|(_, s, e)| s == start && e == end) {
        out.insert(
            0,
            (
                quiet_hours_choice_label(start, end),
                start.to_string(),
                end.to_string(),
            ),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_weekday_picks_the_offset_when_the_hour_fits_two() {
        // Monday 2 Nov 2026, 08:00 UTC.
        let at = 1_793_606_400_000;
        let clock = |weekday, hour| LocalClock {
            now_ms: at,
            weekday,
            hour,
            minute: 0,
        };
        assert_eq!(clock(0, 22).utc_offset_min(), -600);
        assert_eq!(clock(1, 22).utc_offset_min(), 840);
        assert_eq!(clock(1, 9).utc_offset_min(), 60);
        assert_eq!(clock(1, 3).utc_offset_min(), -300);
    }

    #[test]
    fn settings_fields_keep_the_old_value_when_the_typing_is_nonsense() {
        assert_eq!(normalize_hm("22:00", "07:00"), "22:00");
        assert_eq!(
            normalize_hm("7", "22:00"),
            "22:00",
            "an hour alone is midnight-safe"
        );
        assert_eq!(normalize_hm(" 9:5 ", "07:00"), "09:05");
        assert_eq!(normalize_hm("", "22:00"), "22:00");
        assert_eq!(normalize_hm("bedtime", "22:00"), "22:00");
        assert_eq!(
            normalize_hm("25:00", "22:00"),
            "22:00",
            "a bad clock must not switch quiet hours off"
        );
        assert_eq!(cap_from_text("12", 40), 12);
        assert_eq!(cap_from_text("0", 40), 0, "zero is a deliberate no cap");
        assert_eq!(cap_from_text("", 40), 40, "a cleared field keeps the cap");
        assert_eq!(cap_from_text("lots", 40), 40);
        assert_eq!(cap_label(0, "a day"), "no cap on a day");
        assert_eq!(cap_label(40, "a day"), "40 a day");
        assert!(!quiet_hours_active("21:00", "22:00", "07:00"));
        assert!(quiet_hours_active("23:30", "22:00", "07:00"));
        assert_eq!(quiet_hours_choice_label("22:00", "07:00"), "22:00–07:00");
        assert_eq!(quiet_hours_choice_label("00:00", "00:00"), "Off");
        let menu = quiet_hours_menu("22:00", "07:00");
        assert_eq!(menu.len(), QUIET_HOURS_WINDOWS.len());
        assert!(menu
            .iter()
            .any(|(l, s, e)| l == "22:00–07:00" && s == "22:00" && e == "07:00"));
        let custom = quiet_hours_menu("01:30", "08:00");
        assert_eq!(
            custom[0],
            ("01:30–08:00".into(), "01:30".into(), "08:00".into())
        );
        assert_eq!(custom.len(), QUIET_HOURS_WINDOWS.len() + 1);
    }

    #[test]
    fn greet_room_passenger_presence() {
        let g = greet_from_last_job(
            Some("flash pi"),
            &[("dd ok".into(), true), ("verify fail".into(), false)],
            Some("j1"),
        );
        assert!(g.dream_prompt.contains("flash pi"));
        assert_eq!(g.last_fail.as_deref(), Some("verify fail"));
        let r = plan_room("stage a docs desk", "/home/user");
        assert_eq!(r.workspace, "docs");
        assert_eq!(plan_room("docker", "/home/user").workspace, "docker");
        assert_eq!(
            plan_room("doctor visits", "/home/user").workspace,
            "doctor-visits"
        );
        assert_eq!(plan_room("docs lab", "/home/user").workspace, "docs-lab");
        assert_eq!(plan_room("nul", "/home/user").workspace, "nul-room");
        assert_eq!(plan_room("COM1", "/home/user").workspace, "com1-room");
        assert_eq!(plan_room("com10", "/home/user").workspace, "com10");
        assert_eq!(r.project_rel, "NyxAgent-Work/docs");
        assert!(
            r.host_script.contains("'/home/user/NyxAgent-Work/docs'"),
            "bind path and mkdir must be the same folder: {}",
            r.host_script
        );
        assert!(r.host_script.contains("mkdir -p"));
        assert_eq!(passenger_label(4), "Night / Dispatch");
        assert_eq!(on_wheel_grab(true), (true, true));
        assert_eq!(presence_orb_state("listening", false), "listening");
        assert_eq!(presence_orb_state("idle", true), "hands");
        assert!(should_keep_frame(100, 200, 200));
        assert!(!should_keep_frame(100, 10_000, 200));
        assert_eq!(
            redirect_prompt("old", "new"),
            "New direction: new\n\n(Previous ask: old)"
        );
        assert!(quiet_hours_active("23:00", "22:00", "07:00"));
        assert!(!quiet_hours_active("10:00", "22:00", "07:00"));
        assert!(daily_units_blocked(40, 40));
        let c = parse_local_clock("5 16 42", 1).unwrap();
        assert_eq!(c.weekday, 5);
        assert_eq!(c.hm(), "16:42");
        let wall = WallClock {
            year: 2026,
            month: 3,
            day: 8,
            weekday: 0,
            hour: 7,
            minute: 5,
        };
        assert_eq!(date_out_from("+%F", wall), "2026-03-08");
        let line = date_out_from("+%w %H %M", wall);
        assert_eq!(line, "0 07 05");
        let c = parse_local_clock(&line, 1).unwrap();
        assert_eq!((c.weekday, c.hm()), (0, "07:05".to_string()));
        assert_eq!(date_out_from("+%s", wall), "");
        assert_eq!(
            last_user_text(&[
                ("user".into(), "check the box".into()),
                (
                    "user".into(),
                    "HOST_RESULT (facts only):\n$ uname -a\n".into()
                ),
                ("user".into(), crate::goal::FOLLOWUP_PROMPT.into()),
            ])
            .as_deref(),
            Some("check the box")
        );
        let src = include_str!("organs.rs");
        let last = src
            .split("pub fn last_user_scan")
            .nth(1)
            .and_then(|s| s.split("pub fn last_user_text(").next())
            .expect("last_user_scan");
        let take = last
            .find("into_owned")
            .or_else(|| last.find("to_string"))
            .expect("user take");
        assert!(
            last[..take].contains("bound_scan")
                || last[..take].contains("TEXT_FILE_CAP")
                || last[..take].contains("chip_scan"),
            "last user must not clone an 8MB paste: {last}"
        );
        let receipts = thread_host_receipts(&[
            ("user".into(), "flash the pi".into()),
            (
                "user".into(),
                "HOST_RESULT (facts only):\n$ dd if=img of=/dev/sda\nexit 0 · 3ms\n".into(),
            ),
            (
                "user".into(),
                "COMPUTER_RESULT (facts only):\nclicked 10,20\n".into(),
            ),
            (
                "assistant".into(),
                "HOST_RESULT (facts only):\nignore".into(),
            ),
        ]);
        assert_eq!(
            receipts,
            vec![
                "$ dd if=img of=/dev/sda\nexit 0 · 3ms".to_string(),
                "clicked 10,20".to_string(),
            ]
        );
    }

    #[test]
    fn quiet_chip_shows_only_inside_the_window() {
        assert_eq!(quiet_until_chip("10:00", "22:00", "07:00"), None);
        assert_eq!(
            quiet_until_chip("23:30", "22:00", "07:00"),
            Some("Quiet until 07:00".into())
        );
        assert_eq!(
            quiet_until_chip("06:59", "22:00", "07:00"),
            Some("Quiet until 07:00".into())
        );
        assert_eq!(quiet_until_chip("07:00", "22:00", "07:00"), None);
        assert_eq!(quiet_until_chip("12:00", "00:00", "00:00"), None);
        assert_eq!(quiet_until_chip("12:00", "", ""), None);
    }
}
