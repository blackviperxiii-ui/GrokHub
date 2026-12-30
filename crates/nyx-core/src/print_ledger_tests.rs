use super::*;
use crate::creality::{GramsFrom, ToolUse};

/// Seconds, on the printer's clock.
const T0: u64 = 1_760_000_000;
const NOW: u64 = (T0 + 100_000) * 1000;

struct Lab(std::path::PathBuf);

impl Lab {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("nyx-ledger-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// A 500 g spool on Shop, weighed when the clock said `T0`.
    fn spool(&self, material: &str, color: &str) -> String {
        let change = SpoolEdit {
            material: Some(material.into()),
            color: Some(color.into()),
            grams: Some(500.0),
            printer: Some("Shop".into()),
            ..SpoolEdit::default()
        };
        save_spool(&self.0, change, T0 * 1000).unwrap().id
    }

    fn count(&self, jobs: Vec<PastJob>) {
        self.count_as(jobs, true, NOW);
    }

    fn count_as(&self, jobs: Vec<PastJob>, one_feed: bool, now_ms: u64) {
        self.count_on("Shop", jobs, one_feed, now_ms);
    }

    fn count_on(&self, printer: &str, jobs: Vec<PastJob>, one_feed: bool, now_ms: u64) {
        let log = PrinterLog {
            cfs: None,
            jobs,
            totals: None,
            one_feed,
        };
        edit(&self.0, |l| {
            l.count(printer, &log, now_ms);
            Ok(())
        })
        .unwrap();
    }

    fn grams(&self, id: &str) -> f32 {
        let ledger = load(&self.0).unwrap();
        ledger.spools.iter().find(|s| s.id == id).unwrap().grams
    }

    fn assign(&self, job: &PastJob, tool: u8, spool: Option<&str>) -> Result<f32, String> {
        assign(&self.0, "shop", &job.key, tool, spool, NOW + 1)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A finished job `hour` hours after `T0` that used `(material, color, grams)`.
fn job(hour: u64, uses: &[(&str, &str, f32)]) -> PastJob {
    let started = T0 + hour * 3600;
    PastJob {
        key: format!("moonraker:{hour}:{started}"),
        file: "part.gcode".into(),
        name: "part.gcode".into(),
        end: JobEnd::Finished,
        cause: None,
        started,
        ended: Some(started + 600),
        print_secs: Some(600),
        uses: uses
            .iter()
            .enumerate()
            .map(|(n, (material, color, grams))| ToolUse {
                tool: n as u8,
                material: Some(material.to_string()),
                color: (!color.is_empty()).then(|| color.to_string()),
                grams: Some(*grams),
                from: GramsFrom::Slicer,
            })
            .collect(),
        file_kept: true,
        bytes: Some(10),
    }
}

#[test]
fn a_job_comes_off_the_spool_of_its_material_and_color_once() {
    let lab = Lab::new("once");
    let red = lab.spool("PLA", "#FF0000");
    let blue = lab.spool("pla", "#0000ff");
    let petg = lab.spool("PETG", "#ff0000");
    let done = job(1, &[("PLA", "#ff0000", 30.0), ("PETG", "#ff0000", 4.5)]);
    for _ in 0..3 {
        lab.count(vec![done.clone()]);
    }
    assert_eq!(lab.grams(&red), 470.0);
    assert_eq!(lab.grams(&blue), 500.0);
    assert_eq!(lab.grams(&petg), 495.5);

    // The printer's other list tells of the same print under another number.
    let mut twin = done.clone();
    twin.key = "creality:77:77".into();
    twin.started += 400;
    lab.count(vec![twin]);
    assert_eq!(lab.grams(&red), 470.0);
    assert_eq!(load(&lab.0).unwrap().jobs.len(), 1);

    // The same file again, minutes later, is another print.
    let mut again = job(1, &[("PLA", "#ff0000", 30.0)]);
    again.key = "creality:78:78".into();
    again.started += 800;
    lab.count(vec![again]);
    assert_eq!(lab.grams(&red), 440.0);
}

#[test]
fn a_job_waits_for_a_person_when_no_one_spool_fits() {
    let lab = Lab::new("wait");
    let a = lab.spool("PLA", "#ff0000");
    let b = lab.spool("PLA", "#ff0000");
    let done = job(1, &[("PLA", "#ff0000", 30.0)]);
    let odd = job(2, &[("PLA", "#123456", 30.0)]);
    let mixed = job(3, &[]);
    lab.count(vec![mixed, odd.clone(), done.clone()]);
    assert_eq!((lab.grams(&a), lab.grams(&b)), (500.0, 500.0));

    // Said by hand, then corrected, then not counted at all.
    lab.assign(&done, 0, Some(&a)).unwrap();
    assert_eq!((lab.grams(&a), lab.grams(&b)), (470.0, 500.0));
    lab.assign(&done, 0, Some(&b)).unwrap();
    assert_eq!((lab.grams(&a), lab.grams(&b)), (500.0, 470.0));
    lab.assign(&done, 0, None).unwrap();
    assert_eq!((lab.grams(&a), lab.grams(&b)), (500.0, 500.0));

    // That answer stays, even when one spool is left to fit.
    remove_spool(&lab.0, &b).unwrap();
    lab.count(vec![odd.clone(), done.clone()]);
    // No CFS and one spool on the printer: the other print came off it.
    assert_eq!(lab.grams(&a), 470.0);
    assert_eq!(
        lab.assign(&done, 3, Some(&a)).unwrap_err(),
        "That print didn't use that filament."
    );
    assert_eq!(
        lab.assign(&done, 0, Some(&b)).unwrap_err(),
        "That spool isn't in the ledger any more."
    );
}

#[test]
fn weighing_a_spool_settles_every_print_before_it() {
    let lab = Lab::new("weigh");
    let id = lab.spool("PLA", "#ff0000");
    let done = job(1, &[("PLA", "#ff0000", 30.0)]);
    lab.count(vec![done.clone()]);
    let weigh = |grams, at| {
        let change = SpoolEdit {
            id: Some(id.clone()),
            grams: Some(grams),
            ..SpoolEdit::default()
        };
        save_spool(&lab.0, change, at).unwrap()
    };
    weigh(200.0, NOW + 5000);
    // A print that ended before the weighing is in the 200 g already.
    lab.count(vec![job(2, &[("PLA", "#ff0000", 30.0)]), done.clone()]);
    assert_eq!(lab.grams(&id), 200.0);
    let why = assign(&lab.0, "Shop", &done.key, 0, None, NOW + 9000).unwrap_err();
    assert!(why.contains("weighed again since"), "{why}");
    assert_eq!(lab.grams(&id), 200.0);

    // Other changes don't count as weighing, and leave the grams alone.
    let named = SpoolEdit {
        id: Some(id.clone()),
        name: Some("Bench red".into()),
        ..SpoolEdit::default()
    };
    let saved = save_spool(&lab.0, named, NOW + 99_000).unwrap();
    assert_eq!((saved.grams, saved.since), (200.0, NOW + 5000));
}

#[test]
fn a_running_job_counts_when_it_ends_and_a_corrected_end_is_counted_right() {
    let lab = Lab::new("ends");
    let id = lab.spool("PLA", "#ff0000");
    let done = job(1, &[("PLA", "#ff0000", 30.0)]);
    let mut running = done.clone();
    running.end = JobEnd::Running;
    running.ended = None;
    running.uses[0].grams = Some(3.0);
    lab.count(vec![running.clone()]);
    assert_eq!(lab.grams(&id), 500.0);
    assert!(lab
        .assign(&running, 0, Some(&id))
        .unwrap_err()
        .contains("still running"));

    let mut cut = done.clone();
    cut.end = JobEnd::Unfinished;
    cut.uses[0].grams = Some(12.0);
    lab.count(vec![cut]);
    assert_eq!(lab.grams(&id), 488.0);
    // The printer now says it finished after all.
    lab.count(vec![done.clone()]);
    assert_eq!(lab.grams(&id), 470.0);
    // The file is gone from the printer; what was counted stays.
    let mut bare = done;
    bare.uses.clear();
    lab.count(vec![bare]);
    assert_eq!(lab.grams(&id), 470.0);
    let ledger = load(&lab.0).unwrap();
    assert_eq!(ledger.jobs[0].spent[0].need.grams, Some(30.0));
}

#[test]
fn a_spool_never_goes_below_empty_and_gives_back_only_what_it_gave() {
    let lab = Lab::new("empty");
    let id = lab.spool("PLA", "#ff0000");
    let big = job(1, &[("PLA", "#ff0000", 700.0)]);
    lab.count(vec![big.clone()]);
    assert_eq!(lab.grams(&id), 0.0);
    lab.assign(&big, 0, None).unwrap();
    assert_eq!(lab.grams(&id), 500.0);
}

#[test]
fn a_spool_put_on_a_printer_owes_nothing_for_its_older_prints() {
    let lab = Lab::new("moved");
    let id = lab.spool("PLA", "#ff0000");
    let change = |printer: &str, at| {
        let change = SpoolEdit {
            id: Some(id.clone()),
            printer: Some(printer.into()),
            ..SpoolEdit::default()
        };
        save_spool(&lab.0, change, at).unwrap();
    };
    change("", T0 * 1000);
    let older = job(1, &[("PLA", "#ff0000", 30.0)]);
    lab.count(vec![older.clone()]);
    change("Shop", (T0 + 5 * 3600) * 1000);
    lab.count(vec![
        job(6, &[("PLA", "#ff0000", 20.0)]),
        job(2, &[("PLA", "#ff0000", 30.0)]),
        older,
    ]);
    assert_eq!(lab.grams(&id), 480.0);
}

#[test]
fn a_print_already_in_a_spools_weight_takes_nothing_when_picked() {
    let lab = Lab::new("picked");
    let done = job(1, &[("PLA", "#ff0000", 30.0)]);
    lab.count(vec![done.clone()]);
    let change = SpoolEdit {
        material: Some("PLA".into()),
        grams: Some(500.0),
        ..SpoolEdit::default()
    };
    let id = save_spool(&lab.0, change, NOW + 5).unwrap().id;
    let picked = assign(&lab.0, "Shop", &done.key, 0, Some(&id), NOW + 9);
    assert_eq!(picked, Ok(0.0));
    assert_eq!(lab.grams(&id), 500.0);
    assert_eq!(
        load(&lab.0).unwrap().jobs[0].spent[0].taken,
        Some(Taken {
            spool: id,
            grams: 0.0,
            at_ms: NOW + 9
        })
    );

    // Its last grams listed late change nothing either.
    let mut cut = job(2, &[("PLA", "#ff0000", 0.0)]);
    cut.end = JobEnd::Unfinished;
    let id = &load(&lab.0).unwrap().spools[0].id;
    lab.count(vec![cut.clone()]);
    assign(&lab.0, "Shop", &cut.key, 0, Some(id), NOW + 9).unwrap();
    cut.uses[0].grams = Some(12.0);
    lab.count_as(vec![cut], true, NOW + 20);
    assert_eq!(lab.grams(id), 500.0);
}

#[test]
fn weights_read_too_early_are_put_right_later() {
    let lab = Lab::new("early");
    let id = lab.spool("PLA", "#ff0000");
    let done = job(1, &[("PLA", "#ff0000", 30.0)]);
    let mut running = done.clone();
    running.end = JobEnd::Running;
    running.uses[0].grams = Some(0.5);
    // The first read after the end missed the file list.
    let mut bare = done.clone();
    bare.uses.clear();
    lab.count(vec![running]);
    lab.count(vec![bare]);
    assert_eq!(lab.grams(&id), 500.0);
    lab.count(vec![done]);
    assert_eq!(lab.grams(&id), 470.0);

    let mut cut = job(2, &[("PLA", "#ff0000", 0.0)]);
    cut.end = JobEnd::Unfinished;
    lab.count(vec![cut.clone()]);
    cut.uses[0].grams = Some(12.0);
    lab.count(vec![cut.clone()]);
    lab.count(vec![cut]);
    assert_eq!(lab.grams(&id), 458.0);
}

#[test]
fn another_color_counts_only_where_one_spool_can_feed() {
    let lab = Lab::new("feed");
    let id = lab.spool("PLA", "#ffffff");
    let black = job(1, &[("PLA", "#000000", 30.0)]);
    // The CFS didn't answer, so the print may have fed from another slot.
    let plain = job(2, &[("PLA", "", 30.0)]);
    lab.count_as(vec![plain, black.clone()], false, NOW);
    assert_eq!(lab.grams(&id), 500.0);
    lab.count_as(vec![black], true, NOW);
    assert_eq!(lab.grams(&id), 470.0);
}

#[test]
fn a_wrong_printer_clock_neither_loses_nor_repeats_a_print_seen_here() {
    let lab = Lab::new("clock");
    let id = lab.spool("PLA", "#ff0000");
    let weigh = |at| {
        let change = SpoolEdit {
            id: Some(id.clone()),
            grams: Some(500.0),
            ..SpoolEdit::default()
        };
        save_spool(&lab.0, change, at).unwrap();
    };
    // The printer runs days ahead: this print is over, whatever it says.
    let ahead = job(100, &[("PLA", "#0000ff", 30.0)]);
    lab.count_as(vec![ahead.clone()], false, NOW);
    weigh(NOW + 10);
    let mut fits = ahead;
    fits.uses[0].color = Some("#ff0000".into());
    fits.end = JobEnd::Unfinished;
    lab.count_as(vec![fits], false, NOW + 20);
    assert_eq!(lab.grams(&id), 500.0);
    // It runs behind: this print was seen running after the weighing.
    let behind = job(1, &[("PLA", "#ff0000", 30.0)]);
    let mut running = behind.clone();
    running.end = JobEnd::Running;
    lab.count_as(vec![running], false, NOW + 30);
    lab.count_as(vec![behind], false, NOW + 40);
    assert_eq!(lab.grams(&id), 470.0);
}

#[test]
fn a_fault_read_at_the_end_outlives_the_printers_screen() {
    let lab = Lab::new("cause");
    let mut failed = job(1, &[]);
    failed.end = JobEnd::Failed;
    failed.cause = Some("The printer stopped on an error. The printer says: jam".into());
    lab.count(vec![failed.clone()]);
    failed.cause = Some("The printer stopped on an error.".into());
    lab.count(vec![failed]);
    assert_eq!(
        load(&lab.0).unwrap().jobs[0].job.cause.as_deref(),
        Some("The printer stopped on an error. The printer says: jam")
    );
}

#[test]
fn a_ledger_from_before_history_keeps_its_spools_and_old_prints_dont_count() {
    let lab = Lab::new("old");
    std::fs::write(
        lab.0.join(LEDGER_FILE),
        r##"{"spools":[{"id":"s1","material":"PLA","color":"#ff0000","grams":640.5,"printer":"Shop"}]}"##,
    )
    .unwrap();
    assert_eq!(lab.grams("s1"), 640.5);
    lab.count(vec![job(1, &[("PLA", "#ff0000", 30.0)])]);
    assert_eq!(lab.grams("s1"), 640.5);
    lab.count(vec![job(200, &[("PLA", "#ff0000", 30.0)])]);
    assert_eq!(lab.grams("s1"), 610.5);
}

#[test]
fn a_damaged_ledger_is_an_error_and_is_never_written_over() {
    let lab = Lab::new("damaged");
    let path = lab.0.join(LEDGER_FILE);
    std::fs::write(&path, "{\"spools\": [").unwrap();
    let change = SpoolEdit {
        material: Some("PLA".into()),
        grams: Some(1.0),
        ..SpoolEdit::default()
    };
    assert_eq!(
        save_spool(&lab.0, change, NOW).unwrap_err(),
        "The filament ledger can't be read."
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"spools\": [");
}

#[test]
fn spools_and_resin_are_checked_before_they_are_saved() {
    let lab = Lab::new("checked");
    let spool = |raw: &str| {
        let change: SpoolEdit = serde_json::from_str(raw).unwrap();
        save_spool(&lab.0, change, NOW)
    };
    for (raw, why) in [
        (
            r#"{"material":"PLA"}"#,
            "Say how many grams are left on the spool.",
        ),
        (
            r#"{"grams":10}"#,
            "Say what the spool is, like PLA or PETG.",
        ),
        (
            r#"{"material":"PLA","grams":-1}"#,
            "Give the grams left as a number from 0 to 20000.",
        ),
        (
            r#"{"material":"PLA","grams":1,"color":"red"}"#,
            "Give the color as #RRGGBB, or leave it out.",
        ),
        (
            r#"{"material":"P\nLA","grams":1}"#,
            "Keep the material to 64 plain characters.",
        ),
        (
            r#"{"id":"gone","grams":1}"#,
            "That spool isn't in the ledger any more.",
        ),
    ] {
        assert_eq!(spool(raw).unwrap_err(), why, "{raw}");
    }
    assert!(!lab.0.join(LEDGER_FILE).exists());

    // Two spools can't sit in one slot; `null` takes one out.
    let slot = r#""material":"PLA","grams":1,"printer":"Shop","slot":{"boxId":1,"slotId":2}"#;
    let first = spool(&format!("{{{slot}}}")).unwrap();
    let second = spool(&format!("{{{slot}}}")).unwrap();
    let ledger = load(&lab.0).unwrap();
    assert_eq!(ledger.spools[0].id, first.id);
    assert_eq!(ledger.spools[0].slot, None);
    assert_eq!(
        ledger.spools[1].slot,
        Some(SlotAt {
            box_id: 1,
            slot_id: 2
        })
    );
    let kept = spool(&format!(r#"{{"id":"{}","name":"A"}}"#, second.id)).unwrap();
    assert!(kept.slot.is_some());
    let out = spool(&format!(r#"{{"id":"{}","slot":null}}"#, second.id)).unwrap();
    assert_eq!(out.slot, None);

    let resin = |raw: &str| save_resin(&lab.0, serde_json::from_str(raw).unwrap());
    assert_eq!(
        resin(r#"{"ml":500}"#).unwrap_err(),
        "Give the resin a name or a type."
    );
    let bottle = resin(r##"{"ml":500,"kind":"Standard","color":"#808080"}"##).unwrap();
    let used = resin(&format!(r#"{{"id":"{}","ml":420}}"#, bottle.id)).unwrap();
    assert_eq!((used.ml, used.kind.as_str()), (420.0, "Standard"));
    remove_resin(&lab.0, &bottle.id).unwrap();
    assert!(load(&lab.0).unwrap().resins.is_empty());
    assert!(remove_resin(&lab.0, &bottle.id).is_err());
}

#[test]
fn a_tag_is_compared_with_the_ledger_and_never_replaces_it() {
    let read = |material: &str, percent: Option<f32>| SlotReading {
        material: material.into(),
        color: Some("#ff0000".into()),
        rfid_percent: percent,
        at_ms: NOW,
    };
    let spool = |grams: f32, reading: Option<SlotReading>| Spool {
        material: "PLA".into(),
        color: "#ff0000".into(),
        grams,
        capacity: Some(1000.0),
        reading,
        ..Spool::default()
    };
    assert_eq!(tag(&spool(500.0, None)), Tag::ByHand);
    // A slot someone typed in has no tag to trust.
    assert_eq!(tag(&spool(500.0, Some(read("PLA", None)))), Tag::ByHand);
    assert_eq!(
        tag(&spool(500.0, Some(read("PETG", Some(50.0))))),
        Tag::Moved {
            material: "PETG".into()
        }
    );
    for (grams, off) in [(500.0, false), (550.0, false), (551.0, true), (400.0, true)] {
        assert_eq!(
            tag(&spool(grams, Some(read("PLA", Some(50.0))))),
            Tag::Grams {
                percent: 50.0,
                grams: 500.0,
                off
            },
            "{grams}"
        );
    }
}

#[test]
fn only_the_newest_jobs_of_a_printer_are_kept() {
    let lab = Lab::new("prune");
    let id = lab.spool("PLA", "#ff0000");
    for from in (0..250).step_by(50) {
        lab.count(
            (from..from + 50)
                .rev()
                .map(|h| job(h, &[("PLA", "#ff0000", 1.0)]))
                .collect(),
        );
    }
    let jobs = jobs_of(&load(&lab.0).unwrap(), "shop");
    assert_eq!(jobs.len(), 200);
    assert_eq!(jobs[0].job.started, T0 + 249 * 3600);
    assert_eq!(jobs[199].job.started, T0 + 50 * 3600);
    assert_eq!(lab.grams(&id), 250.0);
    // One let go doesn't count again when the printer lists it again.
    for _ in 0..2 {
        lab.count(vec![job(3, &[("PLA", "#ff0000", 1.0)])]);
    }
    assert_eq!(lab.grams(&id), 250.0);
}

#[test]
fn a_printers_file_name_is_made_safe_here() {
    assert_eq!(safe_stem("two tone.gcode"), "two tone");
    assert_eq!(safe_stem("a:b?\u{202e}c.gcode"), "a_b__c");
    assert_eq!(safe_stem("..gcode"), "print");
    assert_eq!(safe_stem(&"x".repeat(200)).len(), 80);
}

#[test]
fn a_sliced_file_names_the_presets_it_was_made_with() {
    let file = "; HEADER\nG28\n; layer_height = 0.2\n; printer_settings_id = K2 Plus 0.4 nozzle\n\
        ; print_settings_id = \"0.20mm Standard\"\n; filament_settings_id = \"Hyper PLA\";\"PETG\"\n";
    assert_eq!(
        slice_presets(file.as_bytes()).unwrap(),
        SlicePresets {
            printer: Some("K2 Plus 0.4 nozzle".into()),
            process: Some("0.20mm Standard".into()),
            filaments: vec!["Hyper PLA".into(), "PETG".into()],
            layer_height: Some("0.2".into()),
        }
    );
    assert_eq!(
        slice_presets(&b"G28\nM104 S200\n"[..]).unwrap(),
        SlicePresets::default()
    );
}

#[test]
fn what_the_person_said_about_a_print_stays_with_its_filament() {
    let lab = Lab::new("rated");
    let stardust = lab.spool("PLA", "#112233");
    let plain = lab.spool("PLA", "#ffffff");
    let name = |id: &str, name: &str| {
        let change = SpoolEdit {
            id: Some(id.into()),
            name: Some(name.into()),
            ..SpoolEdit::default()
        };
        save_spool(&lab.0, change, T0 * 1000).unwrap();
    };
    name(&stardust, "Stardust PLA");
    name(&plain, "Plain PLA");
    let stringy = job(1, &[("PLA", "#112233", 30.0)]);
    let bent = job(2, &[("PLA", "#ffffff", 30.0)]);
    let mut running = job(3, &[("PLA", "#112233", 30.0)]);
    running.end = JobEnd::Running;
    let list = vec![running.clone(), bent.clone(), stringy.clone()];
    lab.count(list.clone());
    let say = |job: &PastJob, outcome| rate(&lab.0, "shop", &job.key, outcome, NOW);
    say(&stringy, Some(Outcome::Stringing)).unwrap();
    say(&bent, Some(Outcome::Warping)).unwrap();
    assert_eq!(
        say(&running, Some(Outcome::Great)).unwrap_err(),
        "That print is still running. Say how it went once it ends."
    );

    // Reading the printer again keeps it, also when its other list names it.
    let mut twin = stringy.clone();
    twin.key = "creality:9:9".into();
    lab.count(vec![running, bent, twin.clone()]);
    let ledger = load(&lab.0).unwrap();
    let past = |id: &str| ledger.past_of(ledger.spools.iter().find(|s| s.id == id).unwrap());
    assert_eq!(past(&stardust).filament, "Stardust PLA");
    assert_eq!(
        Vec::from_iter(past(&stardust).seen),
        [(Outcome::Stringing, 1), (Outcome::Warping, 1)]
    );
    // Strings are about that one filament, and warping about all PLA.
    assert_eq!(Vec::from_iter(past(&plain).seen), [(Outcome::Warping, 1)]);
    let unknown = ledger.past_prints(&Wanted {
        material: "PETG",
        ..Wanted::default()
    });
    assert_eq!((unknown.filament.as_str(), unknown.seen.len()), ("PETG", 0));

    // Another answer replaces it, and none takes it back.
    say(&twin, Some(Outcome::Great)).unwrap();
    let great = load(&lab.0).unwrap();
    assert_eq!(great.past_of(&great.spools[0]).times(Outcome::Stringing), 0);
    assert_eq!(great.past_of(&great.spools[0]).times(Outcome::Great), 1);
    say(&twin, None).unwrap();
    assert_eq!(load(&lab.0).unwrap().jobs[0].rating, None);
}

#[test]
fn a_rating_outlives_its_job_and_fades_behind_ten_newer_ones() {
    let lab = Lab::new("fades");
    lab.spool("PLA", "#ff0000");
    let one = |hour| job(hour, &[("PLA", "#ff0000", 1.0)]);
    lab.count(vec![one(1)]);
    rate(&lab.0, "Shop", &one(1).key, Some(Outcome::Stringing), 1).unwrap();
    lab.count((2..=202).rev().map(one).collect());
    let now = || load(&lab.0).unwrap();
    assert!(!now().jobs.iter().any(|j| j.job.key == one(1).key));
    let kept = now().rated;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].printer.as_deref(), Some("Shop"));
    let strings = || now().past_of(&now().spools[0]).times(Outcome::Stringing);
    assert_eq!(strings(), 1);
    // Newer prints with other trouble don't solve it. Ten of them hide it.
    let marks = Some(Outcome::SupportMarks);
    for hour in 101..=109 {
        rate(&lab.0, "Shop", &one(hour).key, marks, hour).unwrap();
    }
    assert_eq!(strings(), 1);
    rate(&lab.0, "Shop", &one(110).key, marks, 110).unwrap();
    assert_eq!(strings(), 0);
}

#[test]
fn three_great_prints_in_a_row_solve_what_went_wrong_before() {
    let lab = Lab::new("solved");
    lab.spool("PLA", "#ff0000");
    let one = |hour| job(hour, &[("PLA", "#ff0000", 1.0)]);
    lab.count((1..=8).rev().map(one).collect());
    let say = |hour: u64, outcome| rate(&lab.0, "Shop", &one(hour).key, Some(outcome), hour);
    let seen = || {
        let ledger = load(&lab.0).unwrap();
        Vec::from_iter(ledger.past_of(&ledger.spools[0]).seen)
    };
    say(1, Outcome::Stringing).unwrap();
    say(2, Outcome::Great).unwrap();
    say(3, Outcome::Great).unwrap();
    assert_eq!(seen(), [(Outcome::Great, 2), (Outcome::Stringing, 1)]);
    say(4, Outcome::Great).unwrap();
    assert_eq!(seen(), [(Outcome::Great, 3)]);

    // Trouble after them counts, and brings back what the newest three no
    // longer rule out.
    say(5, Outcome::Adhesion).unwrap();
    assert_eq!(
        seen(),
        [
            (Outcome::Great, 3),
            (Outcome::Stringing, 1),
            (Outcome::Adhesion, 1)
        ]
    );
    for hour in 6..=8 {
        say(hour, Outcome::Great).unwrap();
    }
    assert_eq!(seen(), [(Outcome::Great, 6)]);
}

#[test]
fn what_one_printer_did_to_a_print_stays_off_another_printer() {
    let lab = Lab::new("printers");
    let shop = lab.spool("PLA", "#ff0000");
    let on = |id: Option<&str>, printer: &str| {
        let change = SpoolEdit {
            id: id.map(str::to_string),
            material: Some("PLA".into()),
            color: Some("#ff0000".into()),
            grams: Some(500.0),
            printer: Some(printer.into()),
            ..SpoolEdit::default()
        };
        save_spool(&lab.0, change, T0 * 1000).unwrap().id
    };
    let garage = on(None, "Garage");
    let one = |hour| job(hour, &[("PLA", "#ff0000", 1.0)]);
    lab.count(vec![one(2), one(1)]);
    lab.count_on("Garage", vec![one(3)], true, NOW);
    rate(&lab.0, "Shop", &one(1).key, Some(Outcome::Stringing), 1).unwrap();
    rate(&lab.0, "Shop", &one(2).key, Some(Outcome::Warping), 2).unwrap();
    rate(&lab.0, "Garage", &one(3).key, Some(Outcome::LayerShift), 3).unwrap();

    let ledger = load(&lab.0).unwrap();
    let wanted = |printer| {
        ledger.past_prints(&Wanted {
            printer,
            material: "PLA",
            color: Some("#ff0000"),
            ..Wanted::default()
        })
    };
    let at_shop = wanted(Some("shop"));
    assert_eq!(
        Vec::from_iter(at_shop.seen),
        [(Outcome::Stringing, 1), (Outcome::Warping, 1)]
    );
    assert_eq!(at_shop.warped_here, 1);
    // Garage never strung. The PLA still warped, somewhere else.
    let at_garage = wanted(Some("Garage"));
    assert_eq!(
        Vec::from_iter(at_garage.seen),
        [(Outcome::Warping, 1), (Outcome::LayerShift, 1)]
    );
    assert_eq!(at_garage.warped_here, 0);
    // With no printer named, everything counts.
    let anywhere = wanted(None);
    assert_eq!(
        Vec::from_iter(anywhere.seen),
        [
            (Outcome::Stringing, 1),
            (Outcome::Warping, 1),
            (Outcome::LayerShift, 1)
        ]
    );
    assert_eq!(anywhere.warped_here, 1);

    // The spool that strung on Shop starts clean once it moves to Garage.
    let spool = |id: &str| ledger.spools.iter().find(|s| s.id == id).unwrap();
    assert_eq!(ledger.past_of(spool(&shop)).times(Outcome::Stringing), 1);
    assert_eq!(ledger.past_of(spool(&garage)).times(Outcome::Stringing), 0);
    on(Some(&shop), "Garage");
    let moved = load(&lab.0).unwrap();
    let past = moved.past_of(moved.spools.iter().find(|s| s.id == shop).unwrap());
    assert_eq!(Vec::from_iter(past.seen), [(Outcome::Warping, 1)]);
    assert_eq!(past.warped_here, 0);
}

#[test]
fn three_great_prints_on_one_printer_solve_nothing_on_another() {
    let lab = Lab::new("solved-here");
    lab.spool("PLA", "#ff0000");
    let one = |hour| job(hour, &[("PLA", "#ff0000", 1.0)]);
    lab.count(vec![one(1)]);
    lab.count_on("Garage", (2..=4).rev().map(one).collect(), true, NOW);
    rate(&lab.0, "Shop", &one(1).key, Some(Outcome::Stringing), 1).unwrap();
    for hour in 2..=4 {
        rate(&lab.0, "Garage", &one(hour).key, Some(Outcome::Great), hour).unwrap();
    }
    let ledger = load(&lab.0).unwrap();
    let strings = |printer| {
        let wanted = Wanted {
            printer: Some(printer),
            material: "PLA",
            ..Wanted::default()
        };
        ledger.past_prints(&wanted).times(Outcome::Stringing)
    };
    assert_eq!((strings("Shop"), strings("Garage")), (1, 0));
}

#[test]
fn a_ledger_saved_before_printers_and_sources_were_kept_still_reads() {
    let lab = Lab::new("legacy");
    let saved = serde_json::json!({
        "spools": [],
        "jobs": [{
            "printer": "Shop", "key": "moonraker:1:1", "file": "a.gcode", "name": "a.gcode",
            "end": "finished", "cause": null, "started": 1, "ended": 9, "printSecs": 8,
            "fileKept": false, "bytes": null,
            "spent": [{"tool": 0, "material": "PLA", "color": "#ff0000", "grams": 9.0, "from": "slicer"}],
            "rating": {"outcome": "supportMarks", "atMs": 7},
        }],
        "rated": [{
            "outcome": "stringing", "atMs": 5,
            "filaments": [{"spool": null, "material": "PLA", "color": "#ff0000"}],
        }],
    });
    std::fs::write(lab.0.join(LEDGER_FILE), saved.to_string()).unwrap();
    let ledger = load(&lab.0).unwrap();
    assert_eq!(ledger.rated[0].printer, None);
    assert_eq!(ledger.rated[0].rating.source, RatingSource::User);
    assert_eq!(
        ledger.jobs[0].rating,
        Some(Rating {
            outcome: Outcome::SupportMarks,
            at_ms: 7,
            source: RatingSource::User,
        })
    );
    // A rating that names no printer counts on each of them.
    let seen = |printer| {
        let wanted = Wanted {
            printer: Some(printer),
            material: "PLA",
            ..Wanted::default()
        };
        Vec::from_iter(ledger.past_prints(&wanted).seen)
    };
    assert_eq!(
        seen("Shop"),
        [(Outcome::Stringing, 1), (Outcome::SupportMarks, 1)]
    );
    assert_eq!(seen("Garage"), [(Outcome::Stringing, 1)]);
}

#[test]
fn every_way_a_print_can_go_keeps_its_saved_name() {
    let names = [
        (Outcome::Great, "great"),
        (Outcome::Stringing, "stringing"),
        (Outcome::Adhesion, "adhesion"),
        (Outcome::SupportMarks, "supportMarks"),
        (Outcome::Warping, "warping"),
        (Outcome::FusedJoints, "fusedJoints"),
        (Outcome::PoorOverhangs, "poorOverhangs"),
        (Outcome::UnderExtrusion, "underExtrusion"),
        (Outcome::OverExtrusion, "overExtrusion"),
        (Outcome::LayerShift, "layerShift"),
        (Outcome::Spaghetti, "spaghetti"),
    ];
    for (outcome, name) in names {
        assert_eq!(serde_json::json!(outcome), serde_json::json!(name));
        let read: Outcome = serde_json::from_value(serde_json::json!(name)).unwrap();
        assert_eq!(read, outcome);
    }
}

#[test]
fn what_vision_guard_saw_waits_on_the_running_print_for_the_person() {
    let lab = Lab::new("vision");
    lab.spool("PLA", "#ff0000");
    let saw = |file: Option<&str>, outcome| detect(&lab.0, "shop", file, outcome, NOW);
    // The ledger hasn't read the print yet.
    assert_eq!(saw(Some("part.gcode"), Outcome::Spaghetti), Ok(false));
    assert_eq!(load(&lab.0).unwrap().jobs, []);

    let done = job(1, &[("PLA", "#ff0000", 1.0)]);
    let mut running = job(2, &[("PLA", "#ff0000", 1.0)]);
    running.end = JobEnd::Running;
    running.ended = None;
    running.file = "/usr/data/printer_data/gcodes/Part.gcode".into();
    lab.count(vec![running.clone(), done.clone()]);
    // Another file than the one that runs, and a printer with no print.
    assert_eq!(saw(Some("other.gcode"), Outcome::Spaghetti), Ok(false));
    assert_eq!(
        detect(&lab.0, "Garage", None, Outcome::Spaghetti, NOW),
        Ok(false)
    );
    assert_eq!(saw(Some("part.gcode"), Outcome::Spaghetti), Ok(true));
    let rating = |key: &str| {
        let ledger = load(&lab.0).unwrap();
        ledger
            .jobs
            .iter()
            .find(|j| j.job.key == key)
            .unwrap()
            .rating
    };
    let seen = Rating {
        outcome: Outcome::Spaghetti,
        at_ms: NOW,
        source: RatingSource::Vision,
    };
    assert_eq!(rating(&running.key), Some(seen));
    assert_eq!(rating(&done.key), None);
    let text = std::fs::read_to_string(lab.0.join(LEDGER_FILE)).unwrap();
    let file: serde_json::Value = serde_json::from_str(&text).unwrap();
    let saved: Vec<&serde_json::Value> = file["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| !j["rating"].is_null())
        .map(|j| &j["rating"])
        .collect();
    assert_eq!(
        saved,
        [&serde_json::json!({"outcome": "spaghetti", "atMs": NOW, "source": "vision"})]
    );

    // A second look changes nothing, and the next tune of that filament on
    // that printer knows who saw it.
    assert_eq!(saw(None, Outcome::LayerShift), Ok(true));
    assert_eq!(rating(&running.key), Some(seen));
    let ledger = load(&lab.0).unwrap();
    let past = ledger.past_of(&ledger.spools[0]);
    assert_eq!(Vec::from_iter(past.seen), [(Outcome::Spaghetti, 1)]);
    assert_eq!(Vec::from_iter(past.by_vision), [Outcome::Spaghetti]);

    // The print ends, and the same answer from the person makes it theirs.
    let mut ended = running.clone();
    ended.end = JobEnd::Stopped;
    ended.ended = Some(ended.started + 60);
    lab.count(vec![ended.clone(), done.clone()]);
    assert_eq!(rating(&ended.key), Some(seen));
    let say = |outcome| rate(&lab.0, "Shop", &ended.key, outcome, NOW + 5);
    say(Some(Outcome::Spaghetti)).unwrap();
    let agreed = Rating {
        source: RatingSource::User,
        ..seen
    };
    assert_eq!(rating(&ended.key), Some(agreed));
    let ledger = load(&lab.0).unwrap();
    assert!(ledger.past_of(&ledger.spools[0]).by_vision.is_empty());
    // Another answer replaces it, and with the print over Vision Guard has
    // nothing left to tag.
    say(Some(Outcome::Adhesion)).unwrap();
    assert_eq!(saw(None, Outcome::Spaghetti), Ok(false));
    assert_eq!(rating(&ended.key).unwrap().outcome, Outcome::Adhesion);
}

#[test]
fn what_vision_guard_saw_can_be_cleared_while_the_print_still_runs() {
    let lab = Lab::new("vision-clear");
    let mut running = job(1, &[("PLA", "#ff0000", 1.0)]);
    running.end = JobEnd::Running;
    running.ended = None;
    lab.count(vec![running.clone()]);
    assert_eq!(
        detect(&lab.0, "Shop", None, Outcome::LayerShift, NOW),
        Ok(true)
    );
    let say = |outcome| rate(&lab.0, "Shop", &running.key, outcome, NOW + 1);
    // How it went is still for when it ends.
    assert_eq!(
        say(Some(Outcome::LayerShift)).unwrap_err(),
        "That print is still running. Say how it went once it ends."
    );
    assert_eq!(
        load(&lab.0).unwrap().jobs[0].rating.unwrap().source,
        RatingSource::Vision
    );
    say(None).unwrap();
    assert_eq!(load(&lab.0).unwrap().jobs[0].rating, None);
}

#[test]
fn a_print_with_no_material_takes_it_from_the_spool_the_person_gave_it() {
    let lab = Lab::new("unsaid");
    let abs = lab.spool("ABS", "#ff0000");
    let nameless = |hour| {
        let mut print = job(hour, &[("ABS", "", 20.0)]);
        print.uses[0].material = None;
        print
    };
    lab.count(vec![nameless(1)]);
    lab.assign(&nameless(1), 0, Some(&abs)).unwrap();
    rate(
        &lab.0,
        "Shop",
        &nameless(1).key,
        Some(Outcome::Warping),
        NOW,
    )
    .unwrap();
    let warped = || {
        let ledger = load(&lab.0).unwrap();
        ledger.past_of(&ledger.spools[0]).times(Outcome::Warping)
    };
    assert_eq!(warped(), 1);

    // It still counts once the job is no longer listed.
    lab.count((2..=202).rev().map(nameless).collect());
    let kept = load(&lab.0).unwrap().rated;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].filaments[0].material, "ABS");
    assert_eq!(warped(), 1);
}
