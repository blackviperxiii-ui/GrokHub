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
        let log = PrinterLog {
            cfs: None,
            jobs,
            totals: None,
            one_feed,
        };
        edit(&self.0, |l| {
            l.count("Shop", &log, now_ms);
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
    let strings = || now().past_of(&now().spools[0]).times(Outcome::Stringing);
    assert_eq!(strings(), 1);
    // Archived rating kept its printer name.
    assert_eq!(now().rated[0].printer.as_deref(), Some("Shop"));

    // Ten newer non-Great prints push the old Stringing outside the RECENT=10 window.
    for hour in 101..=109 {
        rate(
            &lab.0,
            "Shop",
            &one(hour).key,
            Some(Outcome::Adhesion),
            hour,
        )
        .unwrap();
    }
    assert_eq!(strings(), 1);
    rate(&lab.0, "Shop", &one(110).key, Some(Outcome::Adhesion), 110).unwrap();
    assert_eq!(strings(), 0);
}

#[test]
fn three_consecutive_great_ratings_resolve_older_failures() {
    let lab = Lab::new("decay");
    lab.spool("PLA", "#ff0000");
    let one = |hour| job(hour, &[("PLA", "#ff0000", 1.0)]);
    lab.count((1..=6).rev().map(one).collect());
    rate(&lab.0, "Shop", &one(1).key, Some(Outcome::Stringing), 1).unwrap();
    rate(&lab.0, "Shop", &one(2).key, Some(Outcome::Warping), 2).unwrap();
    rate(&lab.0, "Shop", &one(3).key, Some(Outcome::Great), 3).unwrap();
    rate(&lab.0, "Shop", &one(4).key, Some(Outcome::Great), 4).unwrap();

    let past = || {
        let l = load(&lab.0).unwrap();
        l.past_of(&l.spools[0])
    };
    assert_eq!(past().times(Outcome::Stringing), 1);
    assert_eq!(past().times(Outcome::Warping), 1);

    // The 3rd consecutive Great resolves prior failures.
    rate(&lab.0, "Shop", &one(5).key, Some(Outcome::Great), 5).unwrap();
    assert_eq!(past().times(Outcome::Stringing), 0);
    assert_eq!(past().times(Outcome::Warping), 0);
    assert_eq!(past().times(Outcome::Great), 3);

    // A new unrelated failure after the streak stays active, but resolved
    // failures before the streak cutoff must not reactivate.
    rate(&lab.0, "Shop", &one(6).key, Some(Outcome::LayerShift), 6).unwrap();
    assert_eq!(past().times(Outcome::LayerShift), 1);
    assert_eq!(past().times(Outcome::Stringing), 0);
    assert_eq!(past().times(Outcome::Warping), 0);
}

#[test]
fn new_failure_after_great_streak_does_not_reactivate_older_failures() {
    let lab = Lab::new("cutoff");
    lab.spool("PLA", "#ff0000");
    let one = |hour| job(hour, &[("PLA", "#ff0000", 1.0)]);
    // Stringing → Great → Great → Great → LayerShift
    lab.count((1..=5).rev().map(one).collect());
    rate(&lab.0, "Shop", &one(1).key, Some(Outcome::Stringing), 1).unwrap();
    rate(&lab.0, "Shop", &one(2).key, Some(Outcome::Great), 2).unwrap();
    rate(&lab.0, "Shop", &one(3).key, Some(Outcome::Great), 3).unwrap();
    rate(&lab.0, "Shop", &one(4).key, Some(Outcome::Great), 4).unwrap();
    rate(&lab.0, "Shop", &one(5).key, Some(Outcome::LayerShift), 5).unwrap();

    let past = load(&lab.0)
        .unwrap()
        .past_of(&load(&lab.0).unwrap().spools[0]);
    assert_eq!(past.times(Outcome::LayerShift), 1);
    assert_eq!(
        past.times(Outcome::Stringing),
        0,
        "Stringing before the Great streak must stay resolved"
    );
}

#[test]
fn printer_scoped_outcomes_isolate_printers_while_warping_carries_weighted() {
    let lab = Lab::new("scope");
    let add_spool = |printer: &str| {
        save_spool(
            &lab.0,
            SpoolEdit {
                material: Some("PLA".into()),
                color: Some("#00ff00".into()),
                grams: Some(500.0),
                printer: Some(printer.into()),
                ..SpoolEdit::default()
            },
            T0 * 1000,
        )
        .unwrap()
        .id
    };
    let _a = add_spool("PrinterA");
    let _b = add_spool("PrinterB");
    let count_on = |printer: &str, jobs: Vec<PastJob>| {
        let log = PrinterLog {
            cfs: None,
            jobs,
            totals: None,
            one_feed: true,
        };
        edit(&lab.0, |l| {
            l.count(printer, &log, NOW);
            Ok(())
        })
        .unwrap();
    };
    let scoped = [
        Outcome::Stringing,
        Outcome::Adhesion,
        Outcome::SupportMarks,
        Outcome::LayerShift,
        Outcome::UnderExtrusion,
        Outcome::OverExtrusion,
        Outcome::Spaghetti,
    ];
    let jobs_a: Vec<PastJob> = (1..=10)
        .map(|h| job(h, &[("PLA", "#00ff00", 5.0)]))
        .collect();
    count_on("PrinterA", jobs_a.clone());
    for (idx, outcome) in scoped.iter().enumerate() {
        rate(
            &lab.0,
            "PrinterA",
            &jobs_a[idx].key,
            Some(*outcome),
            10 + idx as u64,
        )
        .unwrap();
    }
    rate(
        &lab.0,
        "PrinterA",
        &jobs_a[7].key,
        Some(Outcome::Warping),
        30,
    )
    .unwrap();
    rate(
        &lab.0,
        "PrinterA",
        &jobs_a[8].key,
        Some(Outcome::Warping),
        31,
    )
    .unwrap();

    let ledger = load(&lab.0).unwrap();
    let on_a = ledger.past_prints(&Wanted {
        printer: Some("PrinterA"),
        material: "PLA",
        color: Some("#00ff00"),
        ..Wanted::default()
    });
    let on_b = ledger.past_prints(&Wanted {
        printer: Some("PrinterB"),
        material: "PLA",
        color: Some("#00ff00"),
        ..Wanted::default()
    });
    for outcome in scoped {
        assert_eq!(on_a.times(outcome), 1, "PrinterA should see {outcome:?}");
        assert_eq!(on_b.times(outcome), 0, "PrinterB must not see {outcome:?}");
    }
    // Warping carries across printers, weighted higher on the same printer.
    assert_eq!(on_a.times(Outcome::Warping), 2);
    assert_eq!(on_a.weight(Outcome::Warping), 4);
    assert_eq!(on_b.times(Outcome::Warping), 1);
    assert_eq!(on_b.weight(Outcome::Warping), 2);
    assert!(on_a.weight(Outcome::Warping) > on_b.weight(Outcome::Warping));
}

#[test]
fn expanded_outcomes_round_trip_camel_case_and_legacy_json_defaults() {
    for (outcome, wire) in [
        (Outcome::Great, "\"great\""),
        (Outcome::Stringing, "\"stringing\""),
        (Outcome::Adhesion, "\"adhesion\""),
        (Outcome::SupportMarks, "\"supportMarks\""),
        (Outcome::Warping, "\"warping\""),
        (Outcome::FusedJoints, "\"fusedJoints\""),
        (Outcome::PoorOverhangs, "\"poorOverhangs\""),
        (Outcome::UnderExtrusion, "\"underExtrusion\""),
        (Outcome::OverExtrusion, "\"overExtrusion\""),
        (Outcome::LayerShift, "\"layerShift\""),
        (Outcome::Spaghetti, "\"spaghetti\""),
    ] {
        assert_eq!(serde_json::to_string(&outcome).unwrap(), wire);
        assert_eq!(serde_json::from_str::<Outcome>(wire).unwrap(), outcome);
    }

    // Legacy JSON without `printer` on `Rated` or `source` on `Rating`.
    let legacy = r##"{
        "spools": [{"id": "s1", "material": "PLA", "color": "#ff0000", "grams": 500, "printer": "PrinterA"}],
        "rated": [{
            "outcome": "stringing",
            "atMs": 42,
            "filaments": [{"spool": "s1", "material": "PLA", "color": "#ff0000"}]
        }]
    }"##;
    let parsed: Ledger = serde_json::from_str(legacy).unwrap();
    assert_eq!(parsed.rated.len(), 1);
    assert_eq!(parsed.rated[0].printer, None);
    assert_eq!(parsed.rated[0].rating.source, RatingSource::User);
    let past = parsed.past_prints(&Wanted {
        printer: Some("PrinterA"),
        material: "PLA",
        color: Some("#ff0000"),
        ..Wanted::default()
    });
    assert_eq!(past.times(Outcome::Stringing), 1);
}

#[test]
fn vision_guard_tags_matching_job_safely_without_overwriting_user_rating() {
    let lab = Lab::new("vision");
    lab.spool("PLA", "#ff0000");

    // No job in ledger yet: Pending without crashing.
    assert_eq!(
        record_vision_outcome(
            &lab.0,
            "Shop",
            Some("benchy.gcode"),
            Outcome::Spaghetti,
            NOW
        ),
        Ok(VisionIngest::Pending)
    );

    let mut running = job(1, &[("PLA", "#ff0000", 12.0)]);
    running.file = "jobs/benchy.gcode".into();
    running.name = "benchy.gcode".into();
    running.end = JobEnd::Running;
    running.ended = None;
    lab.count(vec![running.clone()]);

    assert_eq!(
        record_vision_outcome(
            &lab.0,
            "Shop",
            Some("benchy.gcode"),
            Outcome::Spaghetti,
            NOW + 1
        ),
        Ok(VisionIngest::Recorded)
    );
    let ledger = load(&lab.0).unwrap();
    assert_eq!(
        ledger.jobs[0].rating,
        Some(Rating {
            outcome: Outcome::Spaghetti,
            at_ms: NOW + 1,
            source: RatingSource::Vision,
        })
    );
    let past = ledger.past_prints(&Wanted {
        printer: Some("Shop"),
        material: "PLA",
        color: Some("#ff0000"),
        ..Wanted::default()
    });
    assert_eq!(past.times(Outcome::Spaghetti), 1);
    assert!(past.vision_outcomes.contains(&Outcome::Spaghetti));

    // Finish job and confirm with user rating: source upgrades to User.
    // Vision only matches Running jobs, so a finished print is Pending (not
    // an overwrite of the user rating via an old completed fallback).
    let mut done = running;
    done.end = JobEnd::Finished;
    done.ended = Some(done.started + 600);
    lab.count(vec![done.clone()]);
    rate(&lab.0, "Shop", &done.key, Some(Outcome::Spaghetti), NOW + 2).unwrap();
    assert_eq!(
        load(&lab.0).unwrap().jobs[0].rating.unwrap().source,
        RatingSource::User
    );
    assert_eq!(
        record_vision_outcome(
            &lab.0,
            "Shop",
            Some("benchy.gcode"),
            Outcome::LayerShift,
            NOW + 3
        ),
        Ok(VisionIngest::Pending)
    );
    assert_eq!(
        load(&lab.0).unwrap().jobs[0].rating.unwrap().outcome,
        Outcome::Spaghetti
    );
}

#[test]
fn vision_guard_does_not_tag_older_completed_print_of_same_file() {
    let lab = Lab::new("vision-old");
    lab.spool("PLA", "#ff0000");

    let mut old = job(1, &[("PLA", "#ff0000", 12.0)]);
    old.file = "benchy.gcode".into();
    old.name = "benchy.gcode".into();
    lab.count(vec![old.clone()]);
    rate(&lab.0, "Shop", &old.key, Some(Outcome::Great), NOW).unwrap();

    // Live Vision Guard alert while the current print is not in the ledger yet
    // must not fall back to the previous completed print of the same file.
    assert_eq!(
        record_vision_outcome(
            &lab.0,
            "Shop",
            Some("benchy.gcode"),
            Outcome::Spaghetti,
            NOW + 1
        ),
        Ok(VisionIngest::Pending)
    );
    let ledger = load(&lab.0).unwrap();
    assert_eq!(ledger.jobs.len(), 1);
    assert_eq!(
        ledger.jobs[0].rating.unwrap().outcome,
        Outcome::Great,
        "older completed print must stay untouched"
    );

    // Once the live running job syncs in, the same alert tags that job.
    let mut live = job(2, &[("PLA", "#ff0000", 8.0)]);
    live.file = "jobs/benchy.gcode".into();
    live.name = "benchy.gcode".into();
    live.end = JobEnd::Running;
    live.ended = None;
    lab.count(vec![old, live]);
    assert_eq!(
        record_vision_outcome(
            &lab.0,
            "Shop",
            Some("benchy.gcode"),
            Outcome::Spaghetti,
            NOW + 2
        ),
        Ok(VisionIngest::Recorded)
    );
    let ledger = load(&lab.0).unwrap();
    let live_job = ledger
        .jobs
        .iter()
        .find(|j| j.job.end == JobEnd::Running)
        .unwrap();
    assert_eq!(
        live_job.rating,
        Some(Rating {
            outcome: Outcome::Spaghetti,
            at_ms: NOW + 2,
            source: RatingSource::Vision,
        })
    );
    let old_job = ledger
        .jobs
        .iter()
        .find(|j| j.job.end == JobEnd::Finished)
        .unwrap();
    assert_eq!(old_job.rating.unwrap().outcome, Outcome::Great);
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

#[test]
fn spool_memory_isolated_across_nozzles_printers_and_materials() {
    let lab = Lab::new("calibration");
    let id = lab.spool("PLA", "");
    let other = lab.spool("PLA", "");
    let change = SpoolEdit {
        id: Some(id.clone()),
        ..Default::default()
    };
    let first = Calibration {
        printer: "Shop".into(),
        nozzle: 0.4,
        pressure_advance: Some(0.028),
        flow_ratio: Some(0.98),
        max_volumetric_speed: Some(16.0),
        shrinkage_pct: Some(99.0),
        shrinkage_z_pct: Some(94.0),
        ..Default::default()
    };
    let second = Calibration {
        printer: "Bench".into(),
        nozzle: 0.6,
        flow_ratio: Some(1.01),
        ..Default::default()
    };
    save_spool_with_measurements(&lab.0, change.clone(), vec![first.clone(), second], NOW).unwrap();
    let ledger = load(&lab.0).unwrap();
    let recalled = ledger.calibration(&id, "shop", 0.4).unwrap();
    assert_eq!(recalled.measured_at_ms, NOW);
    assert_eq!(recalled.pa_source, Some(PaSource::UserMeasured));
    assert_eq!(recalled.size_unit, Some(SizeUnit::MeasuredPercent));
    assert_eq!(recalled.pressure_advance, first.pressure_advance);
    assert_eq!(recalled.flow_ratio, first.flow_ratio);
    assert_eq!(recalled.max_volumetric_speed, first.max_volumetric_speed);
    assert_eq!(recalled.shrinkage_pct, first.shrinkage_pct);
    assert_eq!(recalled.shrinkage_z_pct, first.shrinkage_z_pct);
    assert!(ledger.calibration(&other, "Shop", 0.4).is_none());
    assert!(ledger.calibration(&id, "Bench", 0.4).is_none());
    assert!(ledger.calibration(&id, "Shop", 0.6).is_none());

    let clear = Calibration {
        printer: "Shop".into(),
        nozzle: 0.4,
        ..Default::default()
    };
    save_spool_with_measurements(&lab.0, change.clone(), vec![clear], NOW + 1).unwrap();
    let saved = load(&lab.0).unwrap();
    assert!(saved.calibration(&id, "Shop", 0.4).is_none());
    assert_eq!(
        saved.calibration(&id, "Bench", 0.6).unwrap().flow_ratio,
        Some(1.01)
    );

    save_spool(
        &lab.0,
        SpoolEdit {
            material: Some("PETG".into()),
            ..change
        },
        NOW + 2,
    )
    .unwrap();
    assert!(load(&lab.0)
        .unwrap()
        .calibration(&id, "Bench", 0.6)
        .is_none());
}

#[test]
fn ambiguous_legacy_size_and_unverified_pa_are_visible_but_inactive() {
    let ledger: Ledger = serde_json::from_str(
        r#"{"spools":[{"id":"s","material":"PLA",
        "calibrations":[{"printer":"p","nozzle":0.4,"material":"PLA","pressureAdvance":0.04,
        "shrinkage_pct":1,"flowRatio":0.99}]}]}"#,
    )
    .unwrap();
    assert_eq!(ledger.spools[0].calibrations[0].shrinkage_pct, Some(1.0));
    let recalled = ledger.calibration("s", "p", 0.4).unwrap();
    assert_eq!(recalled.flow_ratio, Some(0.99));
    assert_eq!(recalled.pressure_advance, None);
    assert_eq!(recalled.shrinkage_pct, None);
    assert!(serde_json::from_str::<SpoolEdit>(r#"{"calibrations":[]}"#).is_err());
}

#[test]
fn pins_survive_reload_and_stay_with_their_model_and_printer() {
    use crate::print3d::profiles::{SettingKey, SettingValue};
    let lab = Lab::new("pins");
    std::fs::write(lab.0.join(LEDGER_FILE), r#"{"spools":[{"id":"old"}]}"#).unwrap();
    let key = SettingKey::Walls;
    let value = SettingValue::Number(3.0);
    assert!(load(&lab.0).unwrap().pins.is_empty());
    set_pin(&lab.0, "cube", "Shop", key, Some(value.clone())).unwrap();
    let ledger = load(&lab.0).unwrap();
    assert_eq!(ledger.pins("cube", "Shop").get(&key), Some(&value));
    assert!(ledger.pins("vase", "Shop").is_empty());
    assert!(ledger.pins("cube", "Bench").is_empty());
    set_pin(&lab.0, "cube", "Shop", key, None).unwrap();
    let reloaded = load(&lab.0).unwrap();
    assert!(reloaded.pins.is_empty());
    assert_eq!(reloaded.spools[0].id, "old");
}
