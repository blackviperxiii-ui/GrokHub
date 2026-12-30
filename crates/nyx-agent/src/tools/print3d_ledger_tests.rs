use super::super::ledger::{HISTORY, READ, WRITE};
use super::*;
use crate::gate::{self, Decision, Gate, PermMode};

impl Bed {
    fn ledger(&self, name: &str, args: Value) -> ToolOutput {
        let ctx = ToolCtx {
            workspace: &self.dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner: None,
            session: Some(&self.session),
            live: None,
        };
        crate::tools::dispatch(&ctx, name, &args.to_string())
    }

    fn ok(&self, name: &str, args: Value) -> String {
        let out = self.ledger(name, args);
        assert!(!out.failed, "{name}: {}", out.text);
        out.text
    }

    /// One finished print of `cube.gcode`, which used 12.5 g, ended an hour
    /// from now by the printer's clock.
    fn print_once(&self) -> String {
        let start = nyx_core::now_ms() / 1000 + 3000;
        self.state.lock().unwrap().insert(
            "historyList".into(),
            json!([{"id": start, "starttime": start, "usagetime": 600, "usagematerial": 4000.0,
                "size": 900, "printfinish": 1,
                "filename": "/mnt/UDISK/printer_data/gcodes/cube.gcode"}]),
        );
        format!("creality:{start}:{start}")
    }
}

#[test]
fn a_spool_is_added_counted_and_corrected_from_the_chat() {
    let bed = Bed::new("ledger", "PLA", true);
    let slot = |id: i64| json!({"boxId": 1, "slotId": id});
    // The tag says 80 %, so the weight follows from a full spool's.
    let saved = bed.ok(
        WRITE,
        json!({"action": "save_spool", "spool": {"material": "PLA", "color": "#FF0000",
            "capacity": 1000, "printer": "k2", "slot": slot(0)}}),
    );
    assert!(
        saved.contains("PLA #ff0000, 800 g left, on K2 box 1 slot 1"),
        "{saved}"
    );
    let id = saved
        .split("Spool ")
        .nth(1)
        .and_then(|s| s.split(':').next())
        .unwrap()
        .to_string();

    let job = bed.print_once();
    let before = std::fs::read(bed.dir.join("print-lab-filament.json")).unwrap();
    let read = bed.ok(READ, json!({"printer": "K2"}));
    assert!(read.contains("788 g left"), "{read}");
    assert!(read.contains("RFID 80 % is about 800 g"), "{read}");
    assert!(
        read.contains("Loaded and not in the ledger: box 1 slot 2: PETG"),
        "{read}"
    );
    let history = bed.ok(HISTORY, json!({}));
    assert!(
        history.contains(&format!("Job {job}: cube.gcode: finished")),
        "{history}"
    );
    assert!(
        history.contains(&format!("Tool 0: PLA #ff0000, 12.5 g off spool {id}")),
        "{history}"
    );
    // Reading saves nothing.
    assert_eq!(
        std::fs::read(bed.dir.join("print-lab-filament.json")).unwrap(),
        before
    );

    changes();
    let undone = bed.ok(WRITE, json!({"action": "count_job", "job": job}));
    assert_eq!(changes(), [(WRITE.to_string(), Area::Ledger)]);
    assert_eq!(undone, "That print now counts against no spool.");
    assert!(bed
        .ok(READ, json!({"printer": "K2"}))
        .contains("800 g left"));
    bed.ok(WRITE, json!({"action": "count_job", "job": job, "id": id}));
    assert!(bed.ok(READ, json!({})).contains("788 g left"));

    // What the person said about the print shows on its spool and its job.
    let said = Some(nyx_core::print_ledger::Outcome::Stringing);
    nyx_core::print_ledger::rate(&bed.dir, "K2", &job, said, 1).unwrap();
    let read = bed.ok(READ, json!({}));
    assert!(read.contains("recent prints: stringing 1×"), "{read}");
    let history = bed.ok(HISTORY, json!({}));
    assert!(history.contains("The person said: stringing"), "{history}");
    // What Vision Guard saw reads as its own until the person agrees.
    let file = bed.dir.join("print-lab-filament.json");
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    saved["jobs"][0]["rating"]["source"] = json!("vision");
    std::fs::write(&file, saved.to_string()).unwrap();
    let history = bed.ok(HISTORY, json!({}));
    assert!(
        history.contains("Vision Guard saw, and the person hasn't answered: stringing"),
        "{history}"
    );
    nyx_core::print_ledger::rate(&bed.dir, "K2", &job, said, 2).unwrap();
    let history = bed.ok(HISTORY, json!({}));
    assert!(history.contains("The person said: stringing"), "{history}");

    // Stock firmware can't send the file, and says so.
    let clone = bed.ledger(WRITE, json!({"action": "clone_slice", "job": job}));
    assert!(clone.failed);
    // The count above, and nothing for the copy that failed.
    assert_eq!(changes(), [(WRITE.to_string(), Area::Ledger)]);
    assert!(
        clone.text.contains("doesn't let Nyx copy it"),
        "{}",
        clone.text
    );
    bed.ok(WRITE, json!({"action": "remove_spool", "id": id}));
    assert_eq!(
        bed.ok(READ, json!({})),
        "No filament or resin is recorded yet."
    );
    assert!(bed.told().is_empty(), "{:?}", bed.told());
}

#[test]
fn a_spool_without_a_tag_needs_its_weight_said() {
    let bed = Bed::new("ledger-manual", "PLA", true);
    bed.state.lock().unwrap()["boxsInfo"]["materialBoxs"][0]["materials"][1]["state"] = json!(1);
    let add = |extra: Value| {
        let mut spool = json!({"material": "PETG", "capacity": 1000, "printer": "K2",
            "slot": {"boxId": 1, "slotId": 1}});
        spool
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        bed.ledger(WRITE, json!({"action": "save_spool", "spool": spool}))
    };
    let guessed = add(json!({}));
    assert!(guessed.failed);
    assert_eq!(
        guessed.text,
        "That spool has no RFID tag. Ask the person how many grams are left."
    );
    let said = add(json!({"grams": 420}));
    assert!(said.text.contains("420 g left"), "{}", said.text);
    let read = bed.ok(READ, json!({"printer": "K2"}));
    assert!(
        read.contains("420 g left, on K2 box 1 slot 2; no RFID reading"),
        "{read}"
    );

    let wrong = bed.ledger(
        WRITE,
        json!({"action": "save_spool", "spool": {"weight": 3}}),
    );
    assert!(wrong.failed && wrong.text.contains("unknown field `weight`"));
    let lost = bed.ledger(WRITE, json!({"action": "print_it"}));
    assert!(lost.failed && lost.text.starts_with("Pick an action"));
}

#[test]
fn resin_is_kept_beside_filament() {
    let bed = Bed::new("ledger-resin", "PLA", true);
    let saved = bed.ok(
        WRITE,
        json!({"action": "save_resin", "resin": {"kind": "Standard", "ml": 750}}),
    );
    let id = saved
        .strip_prefix("Saved resin ")
        .and_then(|s| s.split(':').next())
        .unwrap();
    assert_eq!(
        bed.ok(READ, json!({})),
        format!("Resin {id}: Standard, 750 ml left")
    );
    bed.ok(WRITE, json!({"action": "remove_resin", "id": id}));
}

#[test]
fn a_read_only_chat_reads_the_ledger_and_cannot_change_it() {
    let bed = Bed::new("ledger-readonly", "PLA", true);
    let gate = Gate {
        mode: PermMode::Always,
        readonly_session: true,
        attended: true,
        desktop: true,
    };
    crate::tools::registry::bind_session(&bed.session);
    let _ = crate::tools::registry::schemas_for(&gate);
    for name in [READ, HISTORY] {
        assert_eq!(gate::decide(&gate, name, false, None), Decision::Run);
        assert_eq!(prepare::tier(name), Some(0));
    }
    assert_eq!(prepare::tier(WRITE), Some(1));
    assert!(matches!(
        gate::decide(&gate, WRITE, true, None),
        Decision::Refuse(_)
    ));
    let args = json!({"action": "save_resin", "resin": {"kind": "Standard", "ml": 750}});
    let out = crate::tools::execute(&bed.dir, &bed.session, WRITE, &args.to_string());
    assert_eq!(out.text, gate::readonly_refusal(WRITE));
    assert!(!bed.dir.join("print-lab-filament.json").exists());
}
