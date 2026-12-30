use super::*;
use nyx_core::creality::FleetPrinter;
use serde_json::{json, Value};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(next_id("halot-test"));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Printer {
    dir: Dir,
    log: Arc<Mutex<Vec<String>>>,
    state: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Printer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Printer {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(Mutex::new("PRINT_GENERAL".to_string()));
        let stop = Arc::new(AtomicBool::new(false));
        let (l, s, done) = (Arc::clone(&log), Arc::clone(&state), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !done.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let (l, s) = (Arc::clone(&l), Arc::clone(&s));
                        std::thread::spawn(move || {
                            stream.set_nonblocking(false).unwrap();
                            let Ok(mut ws) = tungstenite::accept(stream) else {
                                return;
                            };
                            let mut received = 0usize;
                            let mut total = 0usize;
                            while let Ok(message) = ws.read() {
                                match message {
                                    tungstenite::Message::Text(text) => {
                                        let ask: Value =
                                            serde_json::from_str(text.as_str()).unwrap();
                                        let cmd = ask["cmd"].as_str().unwrap_or("");
                                        let reply = match cmd {
                                            "GET_PRINT_STATUS" => json!({
                                                "printStatus": *s.lock().unwrap(),
                                                "filename": "cube.ctb",
                                                "curSliceLayer": 2,
                                                "sliceLayerCount": 10
                                            }),
                                            "VERSION_CHECK" => json!({"version": "1"}),
                                            "START_FILE" => {
                                                l.lock().unwrap().push(cmd.into());
                                                total =
                                                    ask["size"].as_str().unwrap().parse().unwrap();
                                                json!({"cmd": cmd, "errorcode": 0, "compress": false})
                                            }
                                            _ => {
                                                l.lock().unwrap().push(cmd.into());
                                                json!({"status": cmd})
                                            }
                                        };
                                        if ws
                                            .send(tungstenite::Message::text(reply.to_string()))
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                    tungstenite::Message::Binary(data) => {
                                        received += data.len();
                                        l.lock().unwrap().push(format!("chunk {received}"));
                                        let ack = json!({
                                            "cmd": "START_DATA",
                                            "errorcode": 0,
                                            "received": received
                                        });
                                        let _ =
                                            ws.send(tungstenite::Message::text(ack.to_string()));
                                        if received >= total {
                                            let _ = ws.send(tungstenite::Message::text(
                                                json!({"cmd": "CHECK_DATA", "checkstate": 0})
                                                    .to_string(),
                                            ));
                                        }
                                    }
                                    tungstenite::Message::Close(_) => break,
                                    _ => {}
                                }
                            }
                        });
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
        });
        let dir = Dir::new();
        let mut fleet = Fleet::default();
        fleet.put(FleetPrinter {
            name: "Resin".into(),
            link: Link::Lan {
                ip: "127.0.0.1".parse().unwrap(),
                ports: Ports {
                    web: 1,
                    moonraker: 1,
                    stock: 1,
                    halot: port,
                    octoprint: 1,
                },
            },
            key: None,
        });
        fleet.save(&dir.0).unwrap();
        Self {
            dir,
            log,
            state,
            stop,
        }
    }

    fn card(&self, action: HalotAction, file_id: Option<&str>) -> Result<ApprovalCard, String> {
        prepare(
            &self.dir.0,
            PrepareRequest {
                printer: "saved:Resin".into(),
                action,
                file_id: file_id.map(str::to_string),
            },
        )
    }

    fn heard(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

fn confirmed() -> HalotConfirmation {
    HalotConfirmation {
        vat_film_plate: true,
        overwrite: true,
    }
}

#[test]
fn approval_cards_upload_and_start_only_once() {
    let printer = Printer::new();
    let dir = &printer.dir.0;
    let list = printers(dir, false).unwrap();
    assert_eq!(list.printers.len(), 1);
    assert_eq!(list.printers[0].id, "saved:Resin");

    let path = dir.join("cube.ctb");
    std::fs::write(&path, [1, 2, 3, 4, 5, 6]).unwrap();
    let file = read_file(dir, &path).unwrap();
    assert_eq!(file.name, "cube.ctb");

    let card = printer.card(HalotAction::Upload, Some(&file.id)).unwrap();
    assert_eq!(card.tier, 1);
    assert!(card.warning.unwrap().contains("CL-60"));
    assert!(printer.heard().is_empty());

    let updates = Mutex::new(Vec::new());
    let result = approve(dir, &card.id, HalotConfirmation::default(), &|p| {
        updates.lock().unwrap().push((p.sent, p.total))
    })
    .unwrap();
    assert!(result.ok, "{}", result.message);
    assert_eq!(*updates.lock().unwrap(), vec![(0, 6), (6, 6)]);
    assert!(approve(dir, &card.id, confirmed(), &|_| {}).is_err());
    assert_eq!(printer.heard(), vec!["START_FILE", "chunk 6"]);

    let now = status(dir, "saved:Resin").unwrap();
    assert_eq!(now.uploaded.as_deref(), Some("cube.ctb"));

    let start = printer.card(HalotAction::Start, None).unwrap();
    assert_eq!(start.tier, 2);
    let refused = approve(dir, &start.id, HalotConfirmation::default(), &|_| {}).unwrap();
    assert!(!refused.ok);
    assert_eq!(printer.heard(), vec!["START_FILE", "chunk 6"]);

    let start = printer.card(HalotAction::Start, None).unwrap();
    assert!(approve(dir, &start.id, confirmed(), &|_| {}).unwrap().ok);
    assert!(approve(dir, &start.id, confirmed(), &|_| {}).is_err());
    assert_eq!(
        printer.heard(),
        vec!["START_FILE", "chunk 6", "START_PRINT"]
    );
    assert_eq!(status(dir, "saved:Resin").unwrap().uploaded, None);
}

#[test]
fn pause_and_stop_are_sent_once_until_the_printer_changes() {
    let printer = Printer::new();
    let dir = &printer.dir.0;
    *printer.state.lock().unwrap() = "PRINT_PROCESSING".into();

    let first = printer.card(HalotAction::Pause, None).unwrap();
    assert_eq!(first.tier, 1);
    let duplicate = printer.card(HalotAction::Pause, None).unwrap();
    assert!(
        approve(dir, &first.id, HalotConfirmation::default(), &|_| {})
            .unwrap()
            .ok
    );
    assert!(approve(dir, &duplicate.id, HalotConfirmation::default(), &|_| {}).is_err());
    assert!(printer.card(HalotAction::Pause, None).is_err());
    assert!(!status(dir, "saved:Resin").unwrap().can_pause);

    let stop = printer.card(HalotAction::Stop, None).unwrap();
    assert_eq!(stop.tier, 2);
    assert!(
        approve(dir, &stop.id, HalotConfirmation::default(), &|_| {})
            .unwrap()
            .ok
    );
    assert!(printer.card(HalotAction::Stop, None).is_err());
    assert_eq!(printer.heard(), vec!["PRINT_PAUSE", "PRINT_STOP"]);

    *printer.state.lock().unwrap() = "PRINT_STOP".into();
    let now = status(dir, "saved:Resin").unwrap();
    assert!(now.can_upload);
    assert!(!now.can_stop);
}

#[test]
fn changing_the_saved_printer_invalidates_its_card() {
    let printer = Printer::new();
    let dir = &printer.dir.0;
    let file = select(dir, "cube.cxdlp".into(), vec![1, 2, 3, 4]).unwrap();
    let card = printer
        .card(HalotAction::UploadAndStart, Some(&file.id))
        .unwrap();
    assert_eq!(card.tier, 2);
    Fleet::default().save(dir).unwrap();
    assert!(approve(dir, &card.id, confirmed(), &|_| {}).is_err());
    assert!(printer.heard().is_empty());
}
