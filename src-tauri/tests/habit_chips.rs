//! Learned habit chips on the composer's row, through the running learning
//! engine. Own binary because the engine is one per process.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use nyx_core::learn::now::{SituationalContext, Tri};
use nyx_core::learn::{habit, hub, Subject};
use nyx_core::outcome::OutcomeResult;
use nyx_core::run_metrics::{append_run, RunMetrics};
use nyx_core::{ChipKind, ChipMemory, QuickChip, SkillMd};
use nyx_shell::chips::{outcome, row, Chip, LastTurn, RowAsk, Rows, CODE, COMPOSER, HOME};
use nyx_shell::settings::Lane;

fn skill(name: &str) -> SkillMd {
    SkillMd {
        name: name.into(),
        slash: format!("/{name}"),
        ..SkillMd::default()
    }
}

/// `runs` runs of `name` that went well, at `at`.
fn ran(dir: &Path, name: &str, runs: u64, at: u64) {
    for i in 0..runs {
        let run = RunMetrics {
            run: format!("{name}:{i}"),
            class: format!("skill:{name}"),
            result: OutcomeResult::Success,
            model: "grok-code".into(),
            finished_at: at,
            at,
            ..RunMetrics::default()
        };
        append_run(dir, &run, 0).unwrap();
    }
}

struct Shell {
    dir: PathBuf,
    rows: Mutex<Rows>,
    skills: Vec<SkillMd>,
    at: u64,
}

/// One paint of the row.
#[derive(Clone, Copy)]
struct Paint {
    surface: &'static str,
    /// Exchanges in the open chat: another one is a new boundary.
    turns: usize,
    hour: u8,
    draft: &'static str,
    quiet: bool,
    remote: bool,
}

const PAINT: Paint = Paint {
    surface: COMPOSER,
    turns: 1,
    hour: 10,
    draft: "",
    quiet: false,
    remote: false,
};

impl Shell {
    fn paint_with(&self, p: Paint, extra: &[QuickChip]) -> Vec<Chip> {
        let chat: Vec<(String, String)> = (0..p.turns)
            .flat_map(|i| {
                [
                    (
                        "user".to_string(),
                        format!("Where do the photos go, part {i}?"),
                    ),
                    (
                        "assistant".to_string(),
                        "They are on the backup drive.".into(),
                    ),
                ]
            })
            .collect();
        row(
            &self.dir,
            &self.rows,
            RowAsk {
                surface: p.surface,
                chat: &chat,
                draft: p.draft,
                follow_ups: &[],
                last: LastTurn::default(),
                skill_count: 0,
                last_project: "",
                mode: "chat",
                ai_ready: true,
                first_run: false,
                hour: p.hour,
                weekday: 2,
                quiet_hours: p.quiet,
                now_ms: self.at,
                extra,
                skills: &self.skills,
                remote: p.remote,
                lane: Lane::default(),
            },
        )
    }

    fn paint(&self, p: Paint) -> Vec<Chip> {
        self.paint_with(p, &[])
    }

    fn memory(&self) -> ChipMemory {
        nyx_core::load_chip_memory(&self.dir)
    }

    /// A clean slate for the chip log, so no chip rests from being shown.
    fn fresh_log(&self) {
        nyx_core::save_chip_memory(&self.dir, &ChipMemory::default()).unwrap();
    }
}

fn habits(row: &[Chip]) -> Vec<&str> {
    row.iter()
        .filter(|c| c.id.starts_with("habit-"))
        .map(|c| c.value.as_str())
        .collect()
}

/// How often the app wrote down that it tried a habit.
fn tries(at: u64) -> usize {
    hub::view(at)
        .trust
        .decisions
        .iter()
        .filter(|d| d.title.starts_with("Skill water-plants"))
        .count()
}

#[test]
fn a_due_habit_reaches_the_composers_row_and_holds_when_it_should() {
    let dir = std::env::temp_dir().join(format!("nyx-habit-row-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    hub::start(&dir);
    let mut shell = Shell {
        dir: dir.clone(),
        rows: Mutex::new(Rows::fixed_seeds()),
        skills: vec![skill("tidy-up"), skill("water-plants"), skill("plan-week")],
        at: nyx_core::now_ms(),
    };
    let at = shell.at;
    let part = habit::Part::of_hour(hub::local_hour(at));

    // Nothing learned: the row as it was.
    let plain = shell.paint(PAINT);
    assert_eq!(plain.len(), 3, "{plain:?}");
    assert_eq!(habits(&plain), Vec::<&str>::new());

    // Twelve runs around now make a habit. A repaint keeps the row; the next
    // new row has the chip, last, with the same chip still leading.
    ran(&dir, "tidy-up", 12, at);
    assert_eq!(shell.paint(PAINT), plain);
    let next = Paint { turns: 2, ..PAINT };
    let shown = shell.paint(next);
    assert_eq!(shown.len(), 3, "{shown:?}");
    assert_eq!(shown[0].id, plain[0].id);
    assert_eq!(shown[2].id, format!("habit-{}-tidy-up", part.as_str()));
    assert_eq!(shown[2].value, "/tidy-up");
    assert_eq!(shown[2].label, "tidy up");
    assert_eq!(shown[2].hint, format!("You often run this {}", part.when()));
    // The log has the row the page got, with each chip's odds.
    let log = shell.memory();
    let logged = &log.events.last().unwrap().shown;
    assert_eq!(logged.len(), 3);
    assert_eq!((logged[2].source.as_str(), logged[2].p), ("habit", 1.0));

    // The same skill learned as a plain chip: one chip, not two.
    let learned = QuickChip {
        id: "x".into(),
        label: "tidy up".into(),
        value: "/tidy-up".into(),
        kind: ChipKind::Chat,
        score: 1.0,
        hint: String::new(),
        primary: false,
    };
    let mut mem = ChipMemory::default();
    for i in 0..6 {
        nyx_core::remember_chip_click(&mut mem, &learned, None, at - i, 10);
    }
    nyx_core::save_chip_memory(&dir, &mem).unwrap();
    let both = shell.paint(Paint { turns: 3, ..PAINT });
    let same: Vec<_> = both.iter().filter(|c| c.value == "/tidy-up").collect();
    assert_eq!(same.len(), 1, "{both:?}");
    assert!(same[0].id.starts_with("habit-"));
    // A feature's own offer for the skill keeps its place.
    shell.fresh_log();
    let offer = QuickChip {
        id: "focus:tidy".into(),
        score: 120.0,
        ..learned
    };
    let kept = shell.paint_with(Paint { turns: 4, ..PAINT }, &[offer]);
    assert_eq!(habits(&kept), Vec::<&str>::new());
    assert!(kept.iter().any(|c| c.id == "focus:tidy"), "{kept:?}");

    // Only the desktop's main composer.
    shell.fresh_log();
    let new = Paint { turns: 5, ..PAINT };
    for elsewhere in [
        Paint {
            surface: HOME,
            ..new
        },
        Paint {
            surface: CODE,
            ..new
        },
        Paint {
            remote: true,
            ..new
        },
    ] {
        assert_eq!(habits(&shell.paint(elsewhere)), Vec::<&str>::new());
    }
    // Quiet hours, a running turn, a game and Halt each keep it away, on a
    // new row and on one that had it.
    let calm = SituationalContext::default();
    let held = [
        SituationalContext {
            quiet_hours: true,
            ..calm
        },
        SituationalContext {
            turn_busy: true,
            ..calm
        },
        SituationalContext {
            gaming: Tri::Yes,
            ..calm
        },
        SituationalContext {
            halted: true,
            ..calm
        },
    ];
    for ctx in held {
        hub::set_context(ctx);
        assert_eq!(habits(&shell.paint(new)), Vec::<&str>::new(), "{ctx:?}");
    }
    hub::set_context(calm);
    let quiet = Paint { quiet: true, ..new };
    assert_eq!(habits(&shell.paint(quiet)), Vec::<&str>::new());
    assert_eq!(habits(&shell.paint(new)), ["/tidy-up"]);
    for ctx in held {
        hub::set_context(ctx);
        assert_eq!(habits(&shell.paint(new)), Vec::<&str>::new(), "{ctx:?}");
    }
    hub::set_context(calm);
    assert_eq!(habits(&shell.paint(new)), ["/tidy-up"]);

    // A skill run twice is a guess. A held-back boundary shows no row and
    // does not spend the day's try on it.
    ran(&dir, "water-plants", 2, at);
    shell.fresh_log();
    let held_back = (0..24)
        .flat_map(|hour| {
            (6..12).map(move |turns| Paint {
                hour,
                turns,
                ..PAINT
            })
        })
        .find(|p| {
            // Ask with no skills, which weighs no habit.
            let skills = std::mem::take(&mut shell.skills);
            let empty = shell.paint(*p).is_empty();
            shell.skills = skills;
            shell.fresh_log();
            empty
        })
        .expect("one boundary in twenty is held back");
    assert_eq!(shell.paint(held_back), Vec::new());
    assert!(shell.memory().events.last().unwrap().holdout);
    assert_eq!(tries(at), 0);
    // The next shown row tries it, and says so.
    let trying = Paint { turns: 20, ..PAINT };
    let shown = shell.paint(trying);
    assert_eq!(habits(&shown), ["/tidy-up", "/water-plants"]);
    assert_eq!(
        shown[2].hint,
        format!("Trying this: you sometimes run it {}", part.when())
    );
    assert_eq!(tries(at), 1);
    // Repaints of that row, typed in or not, keep it and try nothing more,
    // even with another habit due by now.
    ran(&dir, "plan-week", 30, at);
    shell.fresh_log();
    for draft in ["", "/", ""] {
        let again = shell.paint(Paint { draft, ..trying });
        assert!(!habits(&again).contains(&"/plan-week"), "{again:?}");
    }
    assert_eq!(habits(&shell.paint(trying)), ["/tidy-up", "/water-plants"]);
    assert_eq!(tries(at), 1);

    // A skill that was removed, or a habit the user marked wrong, leaves the
    // very row it is on.
    shell.skills.retain(|s| s.name != "water-plants");
    assert!(!habits(&shell.paint(trying)).contains(&"/water-plants"));
    let tidy = Subject::parse(&format!("habit:tidy-up/{}", part.as_str())).unwrap();
    hub::mark_wrong(&tidy);
    assert_eq!(habits(&shell.paint(trying)), ["/plan-week"]);

    // The tap finds the chip it was shown. A hide is for good.
    let id = format!("habit-{}-plan-week", part.as_str());
    let clock = (10, 2, at);
    let tapped = outcome(&dir, &shell.rows, COMPOSER, &id, true, clock, false);
    assert_eq!(tapped.map(|c| c.value), Some("/plan-week".into()));
    assert_eq!(habits(&shell.paint(trying)), ["/plan-week"]);
    assert!(outcome(&dir, &shell.rows, COMPOSER, &id, false, clock, false).is_some());
    for turns in [20, 21] {
        let after = shell.paint(Paint { turns, ..PAINT });
        assert!(after.iter().all(|c| c.value != "/plan-week"), "{after:?}");
    }
    let _ = fs::remove_dir_all(&dir);
}
