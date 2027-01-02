//! The printer in these tests is a loopback WebSocket that answers like stock
//! Creality OS. No real printer is ever contacted.

use std::cell::RefCell;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Map;
use tungstenite::Message;

use super::*;
use crate::gate::{self, Class, Decision, Gate, PermMode};
use crate::mcp::{ElicitAnswer, ElicitView};
use crate::perm::ConfigGuard;
use crate::tools::dispatch_for_job;

const PACE: Pace = Pace {
    match_to_start: Duration::from_millis(50),
    confirm: Duration::from_millis(400),
    poll: Duration::from_millis(20),
    quiet: Duration::from_millis(300),
};

static NEXT_BED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static CHANGES: RefCell<Vec<PrintLabChange>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn record(change: &PrintLabChange) {
    CHANGES.with(|changes| changes.borrow_mut().push(change.clone()));
}

/// What the desktop was told to read again, by tool, since the last look.
pub(super) fn changes() -> Vec<(String, Area)> {
    CHANGES.with(|changes| {
        let seen = changes.borrow_mut().drain(..).collect::<Vec<_>>();
        seen.into_iter().map(|c| (c.tool, c.area)).collect()
    })
}

type State = Arc<Mutex<Map<String, Value>>>;

/// A saved printer called K2, on a loopback port, with a chat to use it from.
struct Bed {
    dir: PathBuf,
    session: String,
    state: State,
    sets: Arc<Mutex<Vec<Value>>>,
    /// Connections made to the printer so far.
    calls: Arc<AtomicUsize>,
    calls_notify: Arc<(Mutex<usize>, Condvar)>,
    port: u16,
    stop: Arc<AtomicBool>,
    server: Option<JoinHandle<()>>,
    bench: BenchGuard,
    _config: ConfigGuard,
}

impl Bed {
    /// `material` is what `cube.gcode` needs and what CFS slot 1 holds.
    /// `answers` false makes the printer hang up on a start or pause.
    fn new(tag: &str, material: &str, answers: bool) -> Self {
        changes();
        let seq = NEXT_BED.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("print3d-{tag}-{pid}-{seq}"));
        std::fs::create_dir_all(&dir).unwrap();
        let slot = |id: i64, material: &str, selected: i64| {
            json!({"id": id, "type": material, "color": "#0ff0000", "state": 2, "percent": 80,
                   "minTemp": 190, "maxTemp": 240, "selected": selected})
        };
        let Value::Object(state) = json!({
            "state": 0, "nozzleTemp": 25, "bedTemp0": 25, "printFileName": "", "model": "F008",
            "targetNozzleTemp": 0, "targetBedTemp0": 0, "printProgress": 0,
            "boxsInfo": {"materialBoxs": [{"id": 1, "type": 0, "materials": [
                slot(0, material, 0), slot(1, "PETG", 0)]}]},
            "retGcodeFileInfo2": [{
                "name": "cube.gcode", "path": "/mnt/UDISK/printer_data/gcodes/cube.gcode",
                "material": material, "materialColors": "#FF0000", "filamentWeight": "12.5"}],
        }) else {
            unreachable!()
        };
        let mut bed = Self {
            session: format!("print3d-{tag}-{pid}-{seq}"),
            bench: BenchGuard::fresh(),
            _config: ConfigGuard::set(&dir),
            dir,
            state: Arc::new(Mutex::new(state)),
            sets: Arc::default(),
            calls: Arc::default(),
            calls_notify: Arc::new((Mutex::new(0), Condvar::new())),
            port: 0,
            stop: Arc::new(AtomicBool::new(false)),
            server: None,
        };
        let (port, server) = bed.serve(answers);
        bed.port = port;
        bed.server = Some(server);
        Self::fleet(port).save(&bed.dir).unwrap();
        bed
    }

    /// K2, on this loopback port.
    fn fleet(stock: u16) -> Fleet {
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "K2".into(),
            link: Link::Lan {
                ip: Ipv4Addr::LOCALHOST.into(),
                ports: Ports {
                    web: 1,
                    moonraker: 1,
                    stock,
                    halot: 1,
                    octoprint: 1,
                },
            },
            key: None,
        });
        fleet
    }

    fn serve(&self, answers: bool) -> (u16, JoinHandle<()>) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (state, sets) = (Arc::clone(&self.state), Arc::clone(&self.sets));
        let calls = Arc::clone(&self.calls);
        let calls_notify = Arc::clone(&self.calls_notify);
        let stop = Arc::clone(&self.stop);
        let server = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else {
                    break;
                };
                calls.fetch_add(1, Ordering::SeqCst);
                {
                    let (lock, cvar) = &*calls_notify;
                    let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
                    *count += 1;
                    cvar.notify_all();
                }
                let (state, sets) = (Arc::clone(&state), Arc::clone(&sets));
                let stop = Arc::clone(&stop);
                handlers.push(std::thread::spawn(move || {
                    let Ok(mut ws) = tungstenite::accept(stream) else {
                        return;
                    };
                    let _ = ws
                        .get_mut()
                        .set_read_timeout(Some(Duration::from_millis(200)));
                    loop {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        match ws.read() {
                            Ok(Message::Text(text)) => {
                                let ask: Value = serde_json::from_str(text.as_str()).unwrap();
                                let mut now = state.lock().unwrap();
                                if ask["method"] == "set" {
                                    let set = &ask["params"];
                                    sets.lock().unwrap().push(set.clone());
                                    let starts = set.get("multiColorPrint").is_some();
                                    if !answers && (starts || set.get("pause").is_some()) {
                                        return;
                                    }
                                    if starts {
                                        now.insert("state".into(), json!(1));
                                        now.insert("printFileName".into(), json!("/x/cube.gcode"));
                                    }
                                    if set.get("pause") == Some(&json!(1)) {
                                        now.insert("state".into(), json!(5));
                                    }
                                }
                                let frame = Value::Object(now.clone()).to_string();
                                drop(now);
                                let _ = ws.send(Message::text(frame));
                            }
                            Ok(Message::Close(_)) | Err(tungstenite::Error::ConnectionClosed) => {
                                break;
                            }
                            Ok(_) => continue,
                            Err(tungstenite::Error::Io(e))
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) =>
                            {
                                continue;
                            }
                            Err(_) => break,
                        }
                    }
                }));
            }
            for handler in handlers {
                let _ = handler.join();
            }
        });
        (port, server)
    }

    fn wait_calls(&self, at_least: usize, timeout: Duration) -> bool {
        let (lock, cvar) = &*self.calls_notify;
        let deadline = Instant::now() + timeout;
        let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *count < at_least {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if left.is_zero() {
                return false;
            }
            let (guard, wait) = cvar
                .wait_timeout(count, left)
                .unwrap_or_else(|e| e.into_inner());
            count = guard;
            if wait.timed_out() && *count < at_least {
                return false;
            }
        }
        true
    }

    /// What the printer was told to do, by command name.
    fn told(&self) -> Vec<String> {
        let sets = self.sets.lock().unwrap();
        sets.iter()
            .flat_map(|s| s.as_object().unwrap().keys().cloned())
            .collect()
    }

    fn start(&self) -> Value {
        let sets = self.sets.lock().unwrap();
        sets.iter()
            .find_map(|s| s.get("multiColorPrint").cloned())
            .expect("a start went out")
    }

    fn call(&self, person: &Person, name: &str, args: Value) -> ToolOutput {
        person.at(&self.session, || {
            run_at(&self.ctx(None), None, name, &args, PACE)
        })
    }

    fn ctx<'a>(&'a self, owner: Option<&'a str>) -> ToolCtx<'a> {
        ToolCtx {
            workspace: &self.dir,
            desktop: None,
            stop: &|| false,
            tasks: None,
            owner,
            session: Some(&self.session),
            live: None,
        }
    }

    /// The checks, with nobody needed.
    fn check(&self) -> ToolOutput {
        let nobody = Person::new(None);
        self.call(&nobody, PREFLIGHT, json!({"file": "cube.gcode"}))
    }
}

impl Drop for Bed {
    fn drop(&mut self) {
        self.bench.stop_watchers();
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        changes();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Who is at the app: nobody (`None`), or a person who gives every card this
/// answer.
struct Person {
    says: Option<ElicitAnswer>,
    cards: RefCell<Vec<ElicitView>>,
}

impl Person {
    fn new(says: Option<ElicitAnswer>) -> Self {
        Self {
            says,
            cards: RefCell::default(),
        }
    }

    fn presses(label: &str) -> Self {
        Self::new(Some(ElicitAnswer::Accept(json!({"answer": label}))))
    }

    fn at<R>(&self, session: &str, body: impl FnOnce() -> R) -> R {
        let mut emit = |view: ElicitView| self.cards.borrow_mut().push(view);
        let mut wait = |_: &str| self.says.clone().unwrap_or(ElicitAnswer::Decline);
        mcp::with_elicit(self.says.is_some(), session, &mut emit, &mut wait, body)
    }

    fn asked(&self) -> Vec<String> {
        self.cards
            .borrow()
            .iter()
            .map(|c| c.message.clone())
            .collect()
    }
}

#[test]
fn a_print_starts_only_after_its_checks_and_a_tap_on_its_card() {
    let bed = Bed::new("start", "PLA", true);
    let person = Person::presses("Start print");

    // No checks yet: no card, nothing sent.
    let out = bed.call(&person, START, json!({}));
    assert!(
        out.failed && out.text.contains("no fresh checks"),
        "{}",
        out.text
    );
    assert!(person.asked().is_empty());

    let checks = bed.check();
    assert!(!checks.failed, "{}", checks.text);
    assert_eq!(bed.told(), [""; 0]);

    let out = bed.call(&person, START, json!({}));
    assert_eq!(out.text, "K2 started cube.gcode.");
    assert_eq!(changes().last(), Some(&(START.to_string(), Area::Prints)));
    assert_eq!(bed.told(), ["colorMatch", "multiColorPrint"]);
    assert_eq!(bed.start()["enableSelfTest"], json!(1));
    let card = &person.asked()[0];
    assert!(
        card.starts_with("Start printing cube.gcode on K2?"),
        "{card}"
    );
    for shown in [
        "• Printer: 127.0.0.1",
        "• Material: filament 1 (PLA, #ff0000) from box 1 slot 1: PLA #ff0000",
        "• You confirm: The plate is on, clean and empty.",
        "• Calibration: Printer calibration requested",
    ] {
        assert!(card.contains(shown), "{shown:?} is not in {card}");
    }
    let labels: Vec<String> = person.cards.borrow()[0]
        .options
        .iter()
        .map(|o| o.label.clone())
        .collect();
    assert_eq!(labels, ["Start print", "Not now"]);
}

#[test]
fn tpu_starts_with_the_self_test_off() {
    let bed = Bed::new("tpu", "TPU", true);
    assert!(!bed.check().failed);
    let out = bed.call(&Person::presses("Start print"), START, json!({}));
    assert!(!out.failed, "{}", out.text);
    assert_eq!(bed.start()["enableSelfTest"], json!(0));
}

#[test]
fn anything_but_the_exact_button_starts_nothing_and_uses_up_the_checks() {
    let bed = Bed::new("no-tap", "PLA", true);
    for says in [
        ElicitAnswer::Decline,
        ElicitAnswer::Cancel,
        ElicitAnswer::Accept(json!({})),
        ElicitAnswer::Accept(json!({"answer": "Not now"})),
        ElicitAnswer::Accept(json!({"answer": "sure, start print"})),
        ElicitAnswer::Accept(json!({"token": "Start print"})),
    ] {
        assert!(!bed.check().failed);
        let person = Person::new(Some(says.clone()));
        let out = bed.call(&person, START, json!({}));
        assert!(out.failed, "{says:?}");
        assert_eq!(person.asked().len(), 1);
        let again = bed.call(&Person::presses("Start print"), START, json!({}));
        assert!(again.text.contains("no fresh checks"), "{}", again.text);
    }
    assert_eq!(bed.told(), [""; 0]);
}

#[test]
fn a_failed_or_unclear_start_is_never_sent_again() {
    let bed = Bed::new("replay", "PLA", false);
    let person = Person::presses("Start print");
    assert!(!bed.check().failed);
    changes();
    let out = bed.call(&person, START, json!({}));
    assert!(
        out.text.contains("Never start it again to find out"),
        "{}",
        out.text
    );
    // It may have gone through, so the desktop looks at the printer again.
    assert_eq!(changes(), [(START.to_string(), Area::Prints)]);
    // The same call again finds its checks spent.
    let again = bed.call(&person, START, json!({}));
    assert!(again.failed && again.text.contains("no fresh checks"));
    assert_eq!(person.asked().len(), 1);
    assert_eq!(bed.told(), ["colorMatch", "multiColorPrint"]);

    // A refused start is spent too, and carries no kind for the loop's
    // retry of passing errors to act on.
    assert!(!bed.check().failed);
    bed.state.lock().unwrap().insert("state".into(), json!(1));
    let refused = bed.call(&person, START, json!({}));
    assert!(
        refused.failed && refused.text.contains("the printer is printing"),
        "{}",
        refused.text
    );
    assert_eq!(refused.error_kind, None);
    assert_eq!(bed.told().len(), 2);
}

#[test]
fn failed_checks_leave_nothing_to_start() {
    let bed = Bed::new("mismatch", "PLA", true);
    assert!(!bed.check().failed);
    let slots = json!([{"filament": 1, "box": 1, "slot": 2}]);
    let nobody = Person::new(None);
    let out = bed.call(
        &nobody,
        PREFLIGHT,
        json!({"file": "cube.gcode", "slots": slots}),
    );
    assert!(
        out.failed && out.text.contains("The materials don't match"),
        "{}",
        out.text
    );
    // The passed checks before them are gone too.
    let start = bed.call(&Person::presses("Start print"), START, json!({}));
    assert!(start.text.contains("no fresh checks"), "{}", start.text);
    assert_eq!(bed.told(), [""; 0]);
}

/// Each row would run if [`here`] let it: the tap is there and the checks
/// passed. Reading stays open to all of them.
#[test]
fn only_the_chat_a_person_is_in_may_act() {
    let bed = Bed::new("where", "PLA", true);
    let person = Person::presses("Start print");
    let nobody = Person::new(None);
    let job = ToolSet::only([START, CONTROL, STATUS]);
    let act = |who: &Person, owner: Option<&str>, set: Option<&ToolSet>| {
        assert!(!bed.check().failed);
        for (name, args) in [
            (START, json!({})),
            (CONTROL, json!({"action": "home"})),
            (UPLOAD, json!({"path": "cube.gcode"})),
            (ADD, json!({"name": "New", "address": "127.0.0.1"})),
        ] {
            let out = who.at(&bed.session, || {
                run_at(&bed.ctx(owner), set, name, &args, PACE)
            });
            assert!(
                out.failed && out.text.contains("nothing was sent"),
                "{name}: {}",
                out.text
            );
        }
        let read = who.at(&bed.session, || {
            run_at(&bed.ctx(owner), set, STATUS, &json!({}), PACE)
        });
        assert_eq!(read.text.lines().next(), Some("K2: Creality OS F008, idle"));
    };
    act(&nobody, None, None);
    act(&person, Some("helper-1"), None);
    act(&person, None, Some(&job));
    crate::web_origin::start_run(&bed.dir, &bed.session, RunOrigin::Browser).unwrap();
    act(&person, None, None);
    assert_eq!(bed.told(), [""; 0]);
    assert!(person.asked().is_empty());
}

#[test]
fn a_background_job_can_read_a_printer_and_not_touch_it() {
    let bed = Bed::new("background", "PLA", true);
    let set = ToolSet::background();
    let nobody = Person::new(None);
    let call = |name: &str, args: &str| {
        nobody.at(&bed.session, || {
            dispatch_for_job(&bed.ctx(None), name, args, Some(&set))
        })
    };
    assert!(call(STATUS, "{}")
        .text
        .starts_with("K2: Creality OS F008, idle"));
    assert!(call(PRINTERS, "{}")
        .text
        .starts_with("Saved: K2 at 127.0.0.1"));
    for name in PHYSICAL {
        assert_eq!(
            call(name, "{}").text,
            format!("tool_set_outside: `{name}` is not in this job's tool set.")
        );
    }
}

#[test]
fn with_nobody_here_no_mode_latch_rule_or_consent_lets_a_printer_tool_run() {
    let ws = Path::new("/home/user/prints");
    let allow_all = crate::perm::Policy {
        rules: vec![],
        grants: PHYSICAL.iter().map(|n| n.to_string()).collect(),
    };
    for name in PHYSICAL {
        for mode in [PermMode::Auto, PermMode::Always] {
            for latched in [false, true] {
                let mut gate = Gate {
                    mode,
                    readonly_session: false,
                    attended: false,
                    desktop: true,
                };
                let refused = gate::physical_refusal(name);
                for policy in [None, Some(&allow_all)] {
                    assert_eq!(
                        gate::decide_with(&gate, name, "{}", latched, None, ws, policy),
                        Decision::Refuse(refused.clone())
                    );
                    // Never Soft, which auto-review or a routine could clear.
                    assert_eq!(
                        gate::class_of(&gate, name, "{}", latched, None, ws, policy),
                        Class::Refused(refused.clone())
                    );
                }
                assert_eq!(
                    gate::decide(&gate, name, latched, None),
                    Decision::Refuse(refused)
                );
                gate.attended = true;
                assert_eq!(gate::decide(&gate, name, latched, None), Decision::Run);
                gate.readonly_session = true;
                assert!(matches!(
                    gate::decide(&gate, name, latched, None),
                    Decision::Refuse(_)
                ));
            }
        }
    }
}

#[test]
fn nyx_s_own_ideas_never_run_a_printer() {
    use crate::harness::{decide, GateOutcome, MindCheck, Step};
    let mind = MindCheck::new(Arc::new(crate::harness::SystemClock));
    let outcome = decide(Step::Proactive {
        name: START,
        arguments: "{}",
        key: "print",
        mind: &mind,
    });
    assert!(matches!(outcome, GateOutcome::Refuse { .. }), "{outcome:?}");
}

#[test]
fn each_control_waits_for_its_own_tap() {
    let bed = Bed::new("control", "PLA", true);
    bed.state.lock().unwrap().insert("state".into(), json!(1));
    let no = Person::new(Some(ElicitAnswer::Decline));
    let out = bed.call(&no, CONTROL, json!({"action": "pause"}));
    assert!(out.failed);
    assert_eq!(bed.told(), [""; 0]);

    // One that can't run now gets no card.
    let person = Person::presses("Home it");
    let out = bed.call(&person, CONTROL, json!({"action": "home"}));
    assert!(out.text.contains("the printer is printing"), "{}", out.text);
    assert!(person.asked().is_empty());

    let person = Person::presses("Pause print");
    let out = bed.call(&person, CONTROL, json!({"action": "pause"}));
    assert_eq!(out.text, "K2 did it.");
    assert_eq!(
        person.asked(),
        ["Pause the print on K2?\n\n• Printer: 127.0.0.1\n• Now: Creality OS F008, printing, 0 %"]
    );
    assert_eq!(bed.told(), ["pause"]);

    // The card shows the G-code it would send, whole.
    bed.state.lock().unwrap().insert("state".into(), json!(0));
    let person = Person::presses("Send G-code");
    let args = json!({"action": "gcode", "gcode": "G28\nM106 S255"});
    bed.call(&person, CONTROL, args);
    assert!(person.asked()[0].starts_with("Send this G-code on K2?\n\nG28\nM106 S255\n\n"));
    assert_eq!(bed.told(), ["pause", "gcodeCmd", "gcodeCmd"]);
}

#[test]
fn a_wrong_spool_pauses_the_print_and_tells_the_chat() {
    let bed = Bed::new("spool", "PLA", true);
    let hub = crate::tasks::hub_for(&bed.session);
    assert!(!bed.check().failed);
    let person = Person::presses("Start print");
    let started = person.at(&bed.session, || {
        let ctx = ToolCtx {
            tasks: Some(Arc::clone(&hub)),
            ..bed.ctx(None)
        };
        run_at(&ctx, None, START, &json!({}), PACE)
    });
    assert!(!started.failed, "{}", started.text);
    // The watch has to see the print before its first layer. One look makes
    // two connections, so a third says that a look is over. Time can't say it:
    // each look also tries two closed ports, which Windows takes a second or
    // more to give up on.
    let started_at = bed.calls.load(Ordering::SeqCst);
    assert!(
        bed.wait_calls(started_at + 3, Duration::from_secs(30)),
        "the watch never looked"
    );
    {
        let mut state = bed.state.lock().unwrap();
        state.insert("layer".into(), json!(1));
        state["boxsInfo"]["materialBoxs"][0]["materials"][1]["selected"] = json!(1);
    }
    assert!(
        bed.bench.wait_watch_exits(1, Duration::from_secs(30)),
        "the watch never paused the print"
    );
    let told = format!("{:?}", hub.drain_notices());
    assert!(told.contains("Nyx paused cube.gcode on K2"), "{told}");
    assert!(told.contains("box 1 slot 2"), "{told}");
    assert_eq!(bed.told(), ["colorMatch", "multiColorPrint", "pause"]);
}

#[test]
fn a_usb_printer_is_not_opened_before_a_person_says_so() {
    let bed = Bed::new("usb", "PLA", true);
    let mut fleet = Fleet::default();
    fleet.put(FleetPrinter {
        name: "SE".into(),
        link: Link::Usb {
            path: bed.dir.join("ttyUSB0"),
        },
        key: None,
    });
    fleet.save(&bed.dir).unwrap();
    let nobody = Person::new(None);
    let out = bed.call(&nobody, STATUS, json!({}));
    assert!(
        out.failed && out.text.contains("Connect it first"),
        "{}",
        out.text
    );
    let no = Person::new(Some(ElicitAnswer::Decline));
    let out = bed.call(
        &no,
        ADD,
        json!({"name": "SE", "usb": bed.dir.join("ttyUSB0")}),
    );
    assert!(out.text.contains("Nothing was opened"), "{}", out.text);
}

/// A person whose card stays up while `meanwhile` happens.
fn press_after(
    bed: &Bed,
    label: &str,
    meanwhile: &dyn Fn(),
    call: &dyn Fn() -> ToolOutput,
) -> ToolOutput {
    let mut emit = |_: ElicitView| {};
    let mut wait = |_: &str| {
        meanwhile();
        ElicitAnswer::Accept(json!({"answer": label}))
    };
    mcp::with_elicit(true, &bed.session, &mut emit, &mut wait, call)
}

#[test]
fn a_new_file_or_address_while_the_card_is_up_starts_nothing() {
    let bed = Bed::new("meanwhile", "PLA", true);
    let start = || run_at(&bed.ctx(None), None, START, &json!({}), PACE);

    // Another chat sends a file. Even one the printer didn't take counts.
    std::fs::write(bed.dir.join("cube.gcode"), "T0\n; filament_type = ABS\n").unwrap();
    let other_session = format!("{}-other", bed.session);
    let upload = || {
        let other = ToolCtx {
            session: Some(&other_session),
            ..bed.ctx(None)
        };
        run_at(&other, None, UPLOAD, &json!({"path": "cube.gcode"}), PACE);
    };
    assert!(!bed.check().failed);
    let out = press_after(&bed, "Start print", &upload, &start);
    assert!(
        out.text.contains("changed while the card was up"),
        "{}",
        out.text
    );

    // The name was pointed at another printer since the checks.
    assert!(!bed.check().failed);
    Bed::fleet(9).save(&bed.dir).unwrap();
    let out = bed.call(&Person::presses("Start print"), START, json!({}));
    assert!(out.text.contains("at another address now"), "{}", out.text);
    assert_eq!(bed.told(), [""; 0]);
}

#[test]
fn a_file_on_its_way_holds_off_checks_and_starts() {
    let bed = Bed::new("sending", "PLA", true);
    assert!(!bed.check().failed);
    let held = Busy::hold("K2", "127.0.0.1".into()).unwrap();
    let person = Person::presses("Start print");
    let out = bed.call(&person, START, json!({}));
    assert!(out.text.contains("on its way to K2"), "{}", out.text);
    assert!(bed.check().text.contains("on its way to K2"));
    drop(held);
    assert!(!bed.check().failed);
    assert_eq!(bed.told(), [""; 0]);
}

#[test]
fn a_saved_name_moves_to_another_address_only_on_a_tap() {
    let bed = Bed::new("repoint", "PLA", true);
    let no = Person::new(Some(ElicitAnswer::Decline));
    let out = bed.call(&no, ADD, json!({"name": "k2", "address": "127.0.0.2"}));
    assert!(
        out.failed && out.text.contains("is as it was"),
        "{}",
        out.text
    );
    assert_eq!(
        no.asked(),
        ["Point k2 at another printer?\n\n• Now: 127.0.0.1\n• New: 127.0.0.2"]
    );
    assert_eq!(changes(), []);
    let saved = Fleet::load(&bed.dir).unwrap();
    assert_eq!(saved.printers[0].name, "K2");
}

/// The first print's watch must not judge the second by the first's spools.
#[test]
fn a_newer_print_is_not_paused_by_the_watch_over_the_last_one() {
    let bed = Bed::new("newer", "PLA", true);
    let person = Person::presses("Start print");
    let select = |slot: usize| {
        let mut state = bed.state.lock().unwrap();
        for at in 0..2 {
            state["boxsInfo"]["materialBoxs"][0]["materials"][at]["selected"] =
                json!(i64::from(at == slot));
        }
    };
    select(0);
    assert!(!bed.check().failed);
    assert!(!bed.call(&person, START, json!({})).failed);
    let after_first = bed.calls.load(Ordering::SeqCst);
    assert!(
        bed.wait_calls(after_first + 3, Duration::from_secs(30)),
        "first watch never looked"
    );

    // Stopped, and the same file again: now from slot 2, which holds PLA too,
    // in another color.
    {
        let mut state = bed.state.lock().unwrap();
        state.insert("state".into(), json!(4));
        state["boxsInfo"]["materialBoxs"][0]["materials"][1]["type"] = json!("PLA");
        state["boxsInfo"]["materialBoxs"][0]["materials"][1]["color"] = json!("#000ff00");
    }
    let args = json!({"file": "cube.gcode", "slots": [{"filament": 1, "box": 1, "slot": 2}]});
    assert!(!bed.call(&Person::new(None), PREFLIGHT, args).failed);
    select(1);
    assert!(!bed.call(&person, START, json!({})).failed);
    bed.state.lock().unwrap().insert("layer".into(), json!(3));
    let after_layer = bed.calls.load(Ordering::SeqCst);
    assert!(
        bed.bench.wait_watch_exits(1, Duration::from_secs(30)),
        "first watch never ended"
    );
    assert!(
        bed.wait_calls(after_layer + 4, Duration::from_secs(30)),
        "second watch never checked the new print"
    );
    assert!(
        !bed.told().contains(&"pause".to_string()),
        "{:?}",
        bed.told()
    );
}

/// A saved step was agreed to for another print, on another day.
#[test]
fn a_routine_never_runs_a_printer_whoever_approved_it() {
    struct Yes;
    impl crate::routine_run::Approve for Yes {
        fn approve(&self, _: &str, _: &str, _: &str) -> bool {
            true
        }
    }
    let bed = Bed::new("routine", "PLA", true);
    assert!(!bed.check().failed);
    let routine = nyx_core::routine::Routine::parse(
        r#"{"version":1,"name":"print","steps":[{"id":"s","tool":"print3d_start","args":{}}]}"#,
    )
    .unwrap();
    let person = Person::presses("Start print");
    let report = person.at(&bed.session, || {
        crate::routine_run::run_in_session(
            &crate::routine_run::RunSpec {
                routine: &routine,
                dir: &bed.dir,
                workspace: &bed.dir,
                inputs: Map::new(),
                dry_run: false,
                approve: Some(&Yes),
                desktop: None,
                stop: &|| false,
                brain: None,
                words: None,
            },
            Some(&bed.session),
        )
    });
    assert!(
        report.text().contains("it acts on a real machine"),
        "{}",
        report.text()
    );
    assert!(person.asked().is_empty());
    assert_eq!(bed.told(), [""; 0]);
}

/// The tap is what a start or a command rests on, so only the code that shows
/// the card may make one.
#[test]
fn taps_are_made_only_here() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut makers = Vec::new();
    let mut send_paths = Vec::new();
    let mut dirs = vec![
        crates.to_path_buf(),
        crates.parent().unwrap().join("src-tauri/src"),
    ];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() && path.file_name().is_some_and(|n| n != "target") {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                if text.contains("UserTap::on_card(") {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    if name == "send.rs" {
                        send_paths.push(path.clone());
                    }
                    makers.push(name);
                }
            }
        }
    }
    makers.sort();
    // control.rs makes taps for the Printers tab's CFS and printer control cards.
    // preflight.rs makes taps for the Halot resin card.
    // send.rs makes taps for the Print Lab Send panel's approval card.
    // print3d_tests.rs and tests.rs are tests.
    assert_eq!(
        makers,
        [
            "control.rs",
            "preflight.rs",
            "print3d.rs",
            "print3d_tests.rs",
            "send.rs",
            "tests.rs",
        ]
    );

    // In control.rs, only the two approval methods that consume a draft make a tap.
    let control = std::fs::read_to_string(crates.join("nyx-core/src/creality/control.rs")).unwrap();
    let mut owner = "";
    let mut function = "";
    let mut approved_by = Vec::new();
    for line in control.lines() {
        if let Some(rest) = line.strip_prefix("impl ") {
            owner = rest.trim_end_matches(" {");
        } else if line.starts_with("pub fn ") || line.starts_with("fn ") {
            owner = "";
        }
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed
            .strip_prefix("pub fn ")
            .or_else(|| trimmed.strip_prefix("pub(crate) fn "))
            .or_else(|| trimmed.strip_prefix("pub(super) fn "))
            .or_else(|| trimmed.strip_prefix("fn "))
        {
            function = rest.split(['(', '<']).next().unwrap_or("");
        }
        for _ in line.matches("UserTap::on_card(") {
            approved_by.push(format!("{owner}::{function}"));
        }
    }
    assert_eq!(
        approved_by,
        ["MaterialDraft::approve", "ControlDraft::approve"]
    );

    let preflight =
        std::fs::read_to_string(crates.join("nyx-core/src/creality/preflight.rs")).unwrap();
    let (before, halot) = preflight
        .split_once("impl HalotDraft {")
        .expect("HalotDraft implementation");
    assert_eq!(before.matches("UserTap::on_card(").count(), 0);
    let (_, run) = halot.split_once("pub fn run(").expect("HalotDraft::run");
    assert_eq!(halot.matches("UserTap::on_card(").count(), 3);
    assert_eq!(run.matches("UserTap::on_card(").count(), 3);

    // The Send panel makes one tap only after consuming the pending card.
    let send_path = crates
        .parent()
        .unwrap()
        .join("src-tauri/src/print_lab/send.rs");
    assert_eq!(send_paths, std::slice::from_ref(&send_path));
    let send = std::fs::read_to_string(send_path)
        .unwrap()
        .replace("\r\n", "\n");
    // Plate queue reuses this helper, so the signature is `pub(super)`.
    let (before, approval) = send
        .split_once("\npub(super) fn approve_print_with_pace(")
        .or_else(|| send.split_once("\nfn approve_print_with_pace("))
        .expect("approve_print_with_pace");
    let (approval, after) = approval
        .split_once("\n}\n")
        .expect("end of approve_print_with_pace");
    assert_eq!(before.matches("UserTap::on_card(").count(), 0);
    assert_eq!(after.matches("UserTap::on_card(").count(), 0);
    assert_eq!(approval.matches("UserTap::on_card(").count(), 1);
    let (consume, permit) = approval
        .split_once("UserTap::on_card(")
        .expect("Send panel approval tap");
    assert!(consume.contains("lock(&PENDING_STARTS)"));
    assert!(consume.contains("map.remove(&card_id)"));
    assert!(consume.contains(".ok_or("));
    assert!(permit.starts_with("pending.shown)"));
}

/// Each operation is otherwise valid for the reported state. A decline,
/// cancel, fabricated "yes", or the button for another operation is not an
/// approval: prove this at the actual dispatch boundary and on the wire.
#[test]
fn every_control_needs_its_own_exact_approval() {
    let bed = Bed::new("control-exact", "PLA", true);
    for (state, args, button) in [
        (1, json!({"action": "pause"}), "Pause print"),
        (5, json!({"action": "resume"}), "Resume print"),
        (1, json!({"action": "cancel"}), "Stop print"),
        (
            0,
            json!({"action": "temps", "nozzle": 180}),
            "Set temperature",
        ),
        (0, json!({"action": "home"}), "Home it"),
        (0, json!({"action": "jog", "x": 5}), "Move it"),
        (0, json!({"action": "gcode", "gcode": "G28"}), "Send G-code"),
    ] {
        bed.state
            .lock()
            .unwrap()
            .insert("state".into(), json!(state));
        for says in [
            ElicitAnswer::Decline,
            ElicitAnswer::Cancel,
            ElicitAnswer::Accept(json!({"answer": "yes"})),
            ElicitAnswer::Accept(json!({"answer": "Start print"})),
            ElicitAnswer::Accept(json!({"answer": "Not now"})),
            ElicitAnswer::Accept(json!({"token": button})),
        ] {
            let person = Person::new(Some(says.clone()));
            let out = bed.call(&person, CONTROL, args.clone());
            assert!(
                out.failed && out.text.contains("nothing was sent"),
                "{args}: {says:?}: {}",
                out.text
            );
            assert_eq!(out.error_kind, None);
            let cards = person.cards.borrow();
            assert_eq!(cards.len(), 1, "{args}");
            assert_eq!(
                cards[0]
                    .options
                    .iter()
                    .map(|o| o.label.as_str())
                    .collect::<Vec<_>>(),
                [button, "Not now"]
            );
            assert!(bed.told().is_empty(), "{args}: {:?}", bed.told());
        }
    }
}

#[test]
fn an_unconfirmed_control_is_not_replayed_without_a_new_tap() {
    let bed = Bed::new("control-no-answer", "PLA", false);
    bed.state.lock().unwrap().insert("state".into(), json!(1));
    let approved = Person::presses("Pause print");
    let out = bed.call(&approved, CONTROL, json!({"action": "pause"}));
    assert!(out.text.contains("don't send it again"), "{}", out.text);
    assert_eq!(out.error_kind, None);
    assert_eq!(approved.asked().len(), 1);
    assert_eq!(bed.told(), ["pause"]);

    // An automated retry, or a new call with no approval, cannot send the
    // potentially completed command again.
    for person in [Person::new(None), Person::new(Some(ElicitAnswer::Decline))] {
        let again = bed.call(&person, CONTROL, json!({"action": "pause"}));
        assert!(
            again.failed && again.text.contains("nothing was sent"),
            "{}",
            again.text
        );
        assert_eq!(bed.told(), ["pause"]);
    }
}

#[test]
fn bed_cleans_up_state_watchers_and_dir_after_panic() {
    let mut leaked_dir = None;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let bed = Bed::new("panic-cleanup", "PLA", true);
        leaked_dir = Some(bed.dir.clone());
        assert!(!bed.check().failed);
        assert!(
            !bed.call(&Person::presses("Start print"), START, json!({}))
                .failed
        );
        bench(|b| b.busy.insert("127.0.0.1".into()));
        record(&PrintLabChange {
            tool: START.into(),
            area: Area::Prints,
        });
        panic!("simulated assertion panic");
    }));
    assert!(outcome.is_err());
    let leaked_dir = leaked_dir.expect("Bed was created before panic");
    assert!(!leaked_dir.exists(), "temp dir was not removed on panic");
    assert!(
        SCOPED_BENCH.with(|slot| slot.borrow().is_none()),
        "scoped bench was not restored on panic"
    );
    assert!(changes().is_empty(), "CHANGES was not cleared on panic");

    let fresh = Bed::new("after-panic", "PLA", true);
    assert!(!fresh.check().failed, "busy state leaked past panic");
    assert!(changes().is_empty());
}

#[path = "print3d_ledger_tests.rs"]
mod ledger_tests;
