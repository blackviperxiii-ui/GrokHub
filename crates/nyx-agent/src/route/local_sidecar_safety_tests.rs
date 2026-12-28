use super::*;

#[test]
fn slot_replies_are_read_with_and_without_chunked_encoding() {
    let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 49\r\n\r\n[{\"id\":0,\"is_processing\":true},{\"is_processing\":false}]";
    assert_eq!(parse_slots(plain), Slots::Processing(1));
    let body = "[{\"id\":0,\"is_processing\":false}]";
    let chunked = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
        body.len()
    );
    assert_eq!(parse_slots(chunked.as_bytes()), Slots::Processing(0));
    assert_eq!(
        parse_slots(b"HTTP/1.1 501 Not Implemented\r\n\r\n"),
        Slots::Unsupported
    );
    assert_eq!(parse_slots(b"HTTP/1.1 200 OK\r\n\r\n[{"), Slots::Unknown);
}

#[test]
fn orphan_identity_requires_the_server_name_and_its_port() {
    let bin = Path::new("llama-server");
    assert!(command_matches(
        "llama-server -m m.gguf --host 127.0.0.1 --port 8123",
        bin,
        8123
    ));
    assert!(!command_matches("llama-server --port 81230", bin, 8123));
    assert!(!command_matches("other-server --port 8123", bin, 8123));
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::route::local_sidecar::{self as sc, Sidecar, SidecarPaths};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    const SERVER: &str = r#"#!/usr/bin/env python3
import os, sys, json, socket, select, threading, signal, subprocess, time
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler

if "--port" not in sys.argv:
    sys.exit(0)
here = os.path.dirname(os.path.abspath(sys.argv[0]))
port = int(sys.argv[sys.argv.index("--port") + 1])

def mode():
    try:
        with open(os.path.join(here, "mode")) as f:
            return f.read().strip()
    except FileNotFoundError:
        return ""

m = mode()
if m == "stubborn":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)

processing = threading.Event()

class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a):
        pass
    def reply(self, value):
        data = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)
        self.close_connection = True
    def do_GET(self):
        if self.path.startswith("/slots"):
            self.reply([{"id": 0, "is_processing": processing.is_set()}])
        elif self.path.startswith("/health"):
            self.reply({"status": "ok"})
        else:
            self.reply({})
    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(n)
        processing.set()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(b'data: {"choices":[{"index":0,"delta":{"content":"partial"}}]}\n\n')
        self.wfile.flush()
        end = time.time() + 30
        while time.time() < end:
            r, _, _ = select.select([self.connection], [], [], 0.05)
            if r:
                try:
                    if not self.connection.recv(1, socket.MSG_PEEK):
                        break
                except OSError:
                    break
        if m != "ignore-cancel":
            processing.clear()
        self.close_connection = True

try:
    server = ThreadingHTTPServer(("127.0.0.1", port), H)
except OSError:
    sys.stderr.write("couldn't bind HTTP server socket, address already in use\n")
    sys.exit(1)
server.daemon_threads = True
if m == "tree":
    child = subprocess.Popen(["sleep", "60"])
    with open(os.path.join(here, "descendant"), "w") as f:
        f.write(str(child.pid))
server.serve_forever()
"#;

    struct Fixture {
        dir: PathBuf,
        paths: SidecarPaths,
    }

    impl Fixture {
        fn new(label: &str, mode: &str) -> Self {
            let dir = crate::harness::test_dir(label);
            let binary = dir.join("llama-server");
            std::fs::write(&binary, SERVER).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(dir.join("mode"), mode).unwrap();
            let model = dir.join("safety-model.gguf");
            let mut gguf = b"GGUF".to_vec();
            gguf.extend(3u32.to_le_bytes());
            gguf.extend(0u64.to_le_bytes());
            gguf.extend(1u64.to_le_bytes());
            gguf.extend(20u64.to_le_bytes());
            gguf.extend(b"general.architecture");
            gguf.extend(8u32.to_le_bytes());
            gguf.extend(5u64.to_le_bytes());
            gguf.extend(b"llama");
            gguf.resize(96, 0);
            std::fs::write(&model, gguf).unwrap();
            Self {
                dir,
                paths: SidecarPaths { binary, model },
            }
        }

        fn start(&self) -> Sidecar {
            sc::start_planned(&self.paths, None).expect("fake llama-server starts")
        }

        fn launch(&self) -> (Child, Arc<Managed>) {
            let port = sc::free_loopback_port().unwrap();
            let token = sc::random_token();
            let args = vec![
                "--host".to_string(),
                "127.0.0.1".to_string(),
                "--port".to_string(),
                port.to_string(),
            ];
            let mut cmd = sc::llama_command(&self.paths.binary, &args, &token);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let (mut child, m) =
                launch(cmd, &self.paths.binary, "127.0.0.1", port, &token).unwrap();
            let ok = wait(|| m.check_start() == Ok(true));
            if !ok {
                m.stop(&mut child, true);
                panic!("fake server did not start");
            }
            (child, m)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            TEST_PORTS.with(|p| p.borrow_mut().clear());
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    struct Owned(Child, Arc<Managed>);

    impl Drop for Owned {
        fn drop(&mut self) {
            self.1.stop(&mut self.0, true);
        }
    }

    fn owned(f: &Fixture) -> Owned {
        let (c, m) = f.launch();
        Owned(c, m)
    }

    fn wait(mut f: impl FnMut() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        f()
    }

    fn running(pid: u32) -> bool {
        matches!(process(pid), Process::Alive(_))
    }

    /// Rewrite a server's record as if the app that started it had died.
    fn make_orphan(m: &Managed) {
        let mut dead = nyx_core::proc_util::command("true").spawn().unwrap();
        let pid = dead.id();
        dead.wait().unwrap();
        let mut r = m.record.clone();
        r.owner = pid;
        r.owner_started = "1".into();
        std::fs::write(&m.file, serde_json::to_vec(&r).unwrap()).unwrap();
    }

    fn serial() -> MutexGuard<'static, ()> {
        sc::test_lock()
    }

    #[test]
    fn restart_reaps_own_orphans_and_keeps_live_and_foreign_servers() {
        let _one = serial();
        let f = Fixture::new("safety-orphan", "stubborn");
        let mut orphan = owned(&f);
        let live = owned(&f);

        // A llama-server the user started themselves, with no ownership record.
        let foreign_port = sc::free_loopback_port().unwrap();
        let mut foreign = nyx_core::proc_util::command(&f.paths.binary)
            .args(["--host", "127.0.0.1", "--port", &foreign_port.to_string()])
            .env_remove(MARKER)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        make_orphan(&orphan.1);
        let began = Instant::now();
        let fresh = f.start();

        assert!(
            !running(orphan.1.pid()),
            "the orphan is killed even though it ignores SIGTERM"
        );
        assert!(
            began.elapsed() >= TERM_GRACE,
            "SIGTERM comes before SIGKILL"
        );
        assert!(!orphan.1.file.exists(), "the orphan's record is removed");
        assert!(live.1.alive(), "a live server of this app is kept");
        assert!(
            running(foreign.id()),
            "a server the app did not start is kept"
        );
        assert!(fresh.healthy());

        let _ = foreign.kill();
        let _ = foreign.wait();
        let _ = orphan.0.try_wait();
    }

    #[test]
    fn restart_finds_an_orphan_from_its_marker_without_a_record() {
        let _one = serial();
        let f = Fixture::new("safety-marker", "");
        let port = sc::free_loopback_port().unwrap();
        let mut dead = nyx_core::proc_util::command("true").spawn().unwrap();
        let dead_pid = dead.id();
        dead.wait().unwrap();
        use std::os::unix::process::CommandExt;
        let mut cmd = nyx_core::proc_util::command(&f.paths.binary);
        cmd.args(["--host", "127.0.0.1", "--port", &port.to_string()])
            .env(
                MARKER,
                format!("{}|{dead_pid}|1|unrecorded", scope(&records_dir())),
            )
            .process_group(0)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        assert!(wait(|| listeners(port).is_some_and(|l| !l.is_empty())));
        let ended = cleanup_orphans();
        let gone = wait(|| !running(child.id()));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(ended, 1);
        assert!(gone);
    }

    #[test]
    fn a_foreign_server_on_the_port_is_refused_and_another_port_is_used() {
        let _one = serial();
        let f = Fixture::new("safety-foreign", "");
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let server = {
            let hits = hits.clone();
            let done = done.clone();
            std::thread::spawn(move || {
                while !done.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut s, _)) => {
                            hits.fetch_add(1, Ordering::SeqCst);
                            let _ = s.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                            );
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            })
        };

        // Check the refusal directly as well as the restart on another port.
        let token = sc::random_token();
        let args = vec!["--port".to_string(), port.to_string()];
        let mut cmd = sc::llama_command(&f.paths.binary, &args, &token);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let (child, m) = launch(cmd, &f.paths.binary, "127.0.0.1", port, &token).unwrap();
        let direct = Owned(child, m);
        assert_eq!(direct.1.check_start(), Err(PORT_CONFLICT.to_string()));
        assert!(!direct.1.healthy(Duration::from_millis(200)));
        drop(direct);

        TEST_PORTS.with(|p| p.borrow_mut().push_back(port));
        let side = f.start();
        assert_ne!(side.port, port);
        assert!(side.healthy());
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "nothing, including the bearer token, was sent to the foreign server"
        );
        assert!(TcpStream::connect(("127.0.0.1", port)).is_ok());

        done.store(true, Ordering::SeqCst);
        server.join().unwrap();
    }

    #[test]
    fn cancelling_waits_until_the_server_slot_stops_generating() {
        let _one = serial();
        for (label, mode) in [
            ("safety-cancel", ""),
            ("safety-cancel-stuck", "ignore-cancel"),
        ] {
            let f = Fixture::new(label, mode);
            let side = f.start();
            let busy = side.busy();
            let http = crate::route::local_http::from_global_sidecar(busy).unwrap();
            let rt = crate::route::local_pair::orchestrator(http);
            let m = side.managed.clone().unwrap();
            let cancel = CancelToken::new();
            let stopper = {
                let cancel = cancel.clone();
                let m = m.clone();
                std::thread::spawn(move || {
                    let started = wait(|| m.slots() == Slots::Processing(1));
                    cancel.cancel();
                    started
                })
            };
            let req = crate::client::ResponsesRequest {
                model: "local".into(),
                effort: None,
                input: Vec::new(),
                conversation_id: "test".into(),
                tools: Vec::new(),
                hosted_search: false,
                call_timeout: None,
                text_format: None,
            };
            let result = rt.chat_tools_stream(&req, &cancel, &mut |_| {});
            assert!(stopper.join().unwrap(), "the server started generating");
            assert!(result.is_err(), "a cancelled call returns an error");
            if mode.is_empty() {
                assert_eq!(m.slots(), Slots::Processing(0));
                assert!(side.alive(), "a server that stopped generating is kept");
            } else {
                assert!(!side.alive(), "a server that kept generating is stopped");
            }
        }
    }

    #[test]
    fn when_one_server_of_a_pair_dies_the_other_is_stopped() {
        let _one = serial();
        let f = Fixture::new("safety-pair", "");
        for kill_main in [true, false] {
            let mut main = owned(&f);
            let mut worker = owned(&f);
            watch_pair(main.1.clone(), worker.1.clone());
            let (victim, other) = if kill_main {
                (&mut main, &worker)
            } else {
                (&mut worker, &main)
            };
            victim.0.kill().unwrap();
            assert!(
                wait(|| !other.1.alive()),
                "the surviving server is stopped (main killed: {kill_main})"
            );
        }

        let main = owned(&f);
        let mut worker = owned(&f);
        watch_pair(main.1.clone(), worker.1.clone());
        worker.1.stop(&mut worker.0, true);
        check_pairs();
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            main.1.alive(),
            "unloading only the worker on purpose keeps the main server"
        );
    }

    #[test]
    fn stopping_a_server_ends_its_whole_process_group() {
        let _one = serial();
        let f = Fixture::new("safety-tree", "tree");
        let side = f.start();
        let pid = side.pid();
        // SAFETY: getpgid only reads the process group.
        assert_eq!(unsafe { libc::getpgid(pid as libc::pid_t) }, pid as i32);
        let file = f.dir.join("descendant");
        assert!(wait(|| file.exists()));
        let descendant: u32 = std::fs::read_to_string(file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(running(descendant));
        side.stop();
        assert!(!running(pid));
        assert!(wait(|| !running(descendant)));
    }

    const PARENT_HELPER: &str = "GROKHUB_SAFETY_PARENT_HELPER";

    #[test]
    fn parent_death_helper() {
        let Some(dir) = std::env::var_os(PARENT_HELPER) else {
            return;
        };
        let dir = PathBuf::from(dir);
        let binary = dir.join("llama-server");
        let port = sc::free_loopback_port().unwrap();
        let token = sc::random_token();
        let args = vec!["--port".to_string(), port.to_string()];
        let mut cmd = sc::llama_command(&binary, &args, &token);
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
        let (_child, m) = launch(cmd, &binary, "127.0.0.1", port, &token).unwrap();
        assert!(wait(|| m.check_start() == Ok(true)));
        std::fs::write(dir.join("child-pid"), m.pid().to_string()).unwrap();
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn the_server_receives_sigterm_when_its_app_dies() {
        let _one = serial();
        // The stubborn server records nothing; use a normal one, which exits
        // on SIGTERM.
        let f = Fixture::new("safety-parent", "stubborn");
        let mut app = nyx_core::proc_util::command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "route::local_sidecar::safety::tests::linux::parent_death_helper",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PARENT_HELPER, &f.dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let file = f.dir.join("child-pid");
        let started = wait(|| file.exists());
        let pid: u32 = std::fs::read_to_string(&file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let _ = app.kill();
        let _ = app.wait();
        assert!(started && pid > 0, "helper app started its server");

        // SIGTERM is ignored by this server, so it survives the app's death;
        // the next start then removes it.
        std::thread::sleep(Duration::from_millis(300));
        let survived = running(pid);

        let g = Fixture::new("safety-parent-normal", "");
        let mut app2 = nyx_core::proc_util::command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "route::local_sidecar::safety::tests::linux::parent_death_helper",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PARENT_HELPER, &g.dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let file2 = g.dir.join("child-pid");
        let started2 = wait(|| file2.exists());
        let pid2: u32 = std::fs::read_to_string(&file2)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        let _ = app2.kill();
        let _ = app2.wait();
        let ended = pid2 > 0 && wait(|| !running(pid2));

        if pid > 1 && running(pid) {
            signal(pid, true, true);
        }
        if pid2 > 1 && running(pid2) {
            signal(pid2, true, true);
        }
        assert!(
            survived,
            "the app's death sends SIGTERM, which this server ignores"
        );
        assert!(started2 && ended, "a normal server ends when its app dies");
    }
}
