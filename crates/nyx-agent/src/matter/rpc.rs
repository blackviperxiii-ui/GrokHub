//! Stdio JSON-RPC client for the Matter controller sidecar.

use super::bridge::{self, BridgeDeviceSpec, BridgeStatus, BridgedCommand};
use super::store;
use crate::keyring_blob::Backend;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// JSON-RPC lines larger than this fail instead of growing without bound.
const LINE_CAP: usize = 1 << 20;

enum StdoutMsg {
    Line(String),
    Closed,
    Err(String),
}

/// How the sidecar process is launched.
#[derive(Debug, Clone)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub dir: Option<PathBuf>,
}

impl Launch {
    /// Run the TypeScript sidecar under Node with a virtual OnOff device.
    pub fn virtual_node(repo_root: &Path) -> Self {
        let main = repo_root.join("sidecars/matter-controller/src/main.ts");
        Self {
            program: PathBuf::from("node"),
            args: vec![
                "--experimental-strip-types".into(),
                main.to_string_lossy().into(),
            ],
            env: vec![
                ("MATTER_VIRTUAL".into(), "1".into()),
                (
                    "NODE_PATH".into(),
                    repo_root
                        .join("sidecars/matter-controller/node_modules")
                        .to_string_lossy()
                        .into(),
                ),
            ],
            dir: Some(repo_root.join("sidecars/matter-controller")),
        }
    }
}

/// Live JSON-RPC session over the sidecar's stdio.
pub struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout_rx: Receiver<StdoutMsg>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_drain: Option<JoinHandle<()>>,
    config_dir: PathBuf,
    backend: Box<dyn Backend + Send>,
}

impl Client {
    pub fn spawn(
        launch: &Launch,
        config_dir: &Path,
        backend: Box<dyn Backend + Send>,
    ) -> Result<Self, String> {
        let mut client = Self::connect(launch, config_dir, backend)?;
        client.wait_ready(Duration::from_secs(30))?;
        Ok(client)
    }

    fn connect(
        launch: &Launch,
        config_dir: &Path,
        backend: Box<dyn Backend + Send>,
    ) -> Result<Self, String> {
        let mut cmd = nyx_core::proc_util::command(&launch.program);
        cmd.args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(dir) = &launch.dir {
            cmd.current_dir(dir);
        }
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("matter sidecar spawn: {e}"))?;
        let stdin = child.stdin.take().ok_or("matter sidecar stdin")?;
        let stdout = child.stdout.take().ok_or("matter sidecar stdout")?;
        let stderr = child.stderr.take().ok_or("matter sidecar stderr")?;
        let stderr_drain = std::thread::spawn(move || drain_stderr(stderr));
        let (tx, stdout_rx) = mpsc::channel();
        let stdout_reader = std::thread::spawn(move || read_stdout_lines(stdout, tx));
        Ok(Self {
            child,
            stdin,
            stdout_rx,
            stdout_reader: Some(stdout_reader),
            stderr_drain: Some(stderr_drain),
            config_dir: config_dir.to_path_buf(),
            backend,
        })
    }

    fn wait_ready(&mut self, budget: Duration) -> Result<(), String> {
        let deadline = Instant::now() + budget;
        while Instant::now() < deadline {
            let line = self.read_line_deadline(deadline)?;
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if v.get("method").and_then(|m| m.as_str()) == Some("ready") {
                return Ok(());
            }
            // Storage requests can arrive before ready if the controller boots early.
            if let Some(method) = v.get("method").and_then(|m| m.as_str()) {
                if method.starts_with("storage.") {
                    self.handle_storage(&v)?;
                }
            }
        }
        Err("matter sidecar ready timeout".into())
    }

    fn read_line_deadline(&mut self, deadline: Instant) -> Result<String, String> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                self.kill_child();
                return Err("matter sidecar read timeout".into());
            }
            match self.stdout_rx.recv_timeout(left) {
                Ok(StdoutMsg::Line(line)) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    return Ok(trimmed.to_string());
                }
                Ok(StdoutMsg::Closed) => {
                    return Err("matter sidecar closed stdout".into());
                }
                Ok(StdoutMsg::Err(err)) => {
                    self.kill_child();
                    return Err(err);
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.kill_child();
                    return Err("matter sidecar read timeout".into());
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("matter sidecar closed stdout".into());
                }
            }
        }
    }

    fn kill_child(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn handle_storage(&mut self, req: &Value) -> Result<(), String> {
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(json!({}));
        let result = match method {
            "storage.get" => {
                let key = params.get("key").and_then(|k| k.as_str()).unwrap_or("");
                match store::storage_get(&self.config_dir, &*self.backend, key)? {
                    Some(v) => json!(v),
                    None => Value::Null,
                }
            }
            "storage.set" => {
                let key = params.get("key").and_then(|k| k.as_str()).unwrap_or("");
                let value = params.get("value").and_then(|k| k.as_str()).unwrap_or("");
                store::storage_set(&self.config_dir, &*self.backend, key, value)?;
                Value::Bool(true)
            }
            "storage.delete" => {
                let key = params.get("key").and_then(|k| k.as_str()).unwrap_or("");
                store::storage_delete(&self.config_dir, &*self.backend, key)?;
                Value::Bool(true)
            }
            _ => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": "unknown storage method", "data": { "code": "unknown_method" } }
                });
                self.write_json(&err)?;
                return Ok(());
            }
        };
        self.write_json(&json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    fn handle_bridge_command(&self, req: &Value) {
        if let Some(params) = req.get("params") {
            if let Ok(cmd) = serde_json::from_value::<BridgedCommand>(params.clone()) {
                let _ = bridge::forward_command(&cmd);
            }
        }
    }

    fn write_json(&mut self, v: &Value) -> Result<(), String> {
        let mut line = v.to_string();
        line.push('\n');
        self.stdin
            .write_all(line.as_bytes())
            .map_err(|e| format!("matter sidecar write: {e}"))?;
        self.stdin.flush().map_err(|e| e.to_string())
    }

    /// Call a JSON-RPC method and return the raw result value.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, MatterError> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.write_json(&req).map_err(|e| MatterError {
            code: "io".into(),
            message: e,
        })?;

        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let line = self.read_line_deadline(deadline).map_err(|e| MatterError {
                code: "io".into(),
                message: e,
            })?;
            let v: Value = serde_json::from_str(&line).map_err(|e| MatterError {
                code: "io".into(),
                message: e.to_string(),
            })?;
            if let Some(method) = v.get("method").and_then(|m| m.as_str()) {
                if method.starts_with("storage.") {
                    self.handle_storage(&v).map_err(|e| MatterError {
                        code: "storage".into(),
                        message: e,
                    })?;
                    continue;
                }
                if method == "bridge.command" {
                    self.handle_bridge_command(&v);
                    continue;
                }
            }
            let Some(resp_id) = v.get("id") else {
                continue;
            };
            if resp_id.as_u64() != Some(id) && resp_id.as_i64() != Some(id as i64) {
                continue;
            }
            if let Some(err) = v.get("error") {
                let code = err
                    .pointer("/data/code")
                    .and_then(|c| c.as_str())
                    .unwrap_or("error")
                    .to_string();
                let message = err
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("matter error")
                    .to_string();
                return Err(MatterError { code, message });
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    pub fn commission(&mut self, code: &str) -> Result<String, MatterError> {
        let result = self.call("commission", json!({ "code": code }))?;
        result
            .get("nodeId")
            .and_then(|n| {
                n.as_str()
                    .map(|s| s.to_string())
                    .or_else(|| n.as_u64().map(|u| u.to_string()))
            })
            .ok_or_else(|| MatterError {
                code: "error".into(),
                message: format!("commission missing nodeId: {result}"),
            })
    }

    pub fn read(
        &mut self,
        node: &str,
        endpoint: u32,
        cluster: &str,
        attr: &str,
    ) -> Result<Value, MatterError> {
        self.call(
            "read",
            json!({
                "node": node,
                "endpoint": endpoint,
                "cluster": cluster,
                "attr": attr,
            }),
        )
    }

    pub fn invoke(
        &mut self,
        node: &str,
        endpoint: u32,
        cluster: &str,
        command: &str,
        args: Value,
    ) -> Result<Value, MatterError> {
        self.call(
            "invoke",
            json!({
                "node": node,
                "endpoint": endpoint,
                "cluster": cluster,
                "command": command,
                "args": args,
            }),
        )
    }

    pub fn remove(&mut self, node: &str) -> Result<(), MatterError> {
        self.call("remove", json!({ "node": node }))?;
        Ok(())
    }

    pub fn bridge_start(
        &mut self,
        devices: &[BridgeDeviceSpec],
        passcode: Option<u32>,
        discriminator: Option<u16>,
    ) -> Result<BridgeStatus, MatterError> {
        let mut params = json!({ "devices": devices });
        if let Some(p) = passcode {
            params["passcode"] = json!(p);
        }
        if let Some(d) = discriminator {
            params["discriminator"] = json!(d);
        }
        let result = self.call("bridge.start", params)?;
        serde_json::from_value(result).map_err(|e| MatterError {
            code: "error".into(),
            message: format!("invalid bridge.start response: {e}"),
        })
    }

    pub fn bridge_stop(&mut self) -> Result<BridgeStatus, MatterError> {
        let result = self.call("bridge.stop", json!({}))?;
        serde_json::from_value(result).map_err(|e| MatterError {
            code: "error".into(),
            message: format!("invalid bridge.stop response: {e}"),
        })
    }

    pub fn bridge_status(&mut self) -> Result<BridgeStatus, MatterError> {
        let result = self.call("bridge.status", json!({}))?;
        serde_json::from_value(result).map_err(|e| MatterError {
            code: "error".into(),
            message: format!("invalid bridge.status response: {e}"),
        })
    }

    #[cfg(test)]
    pub(crate) fn bridge_virtual_write(
        &mut self,
        device_id: &str,
        command: &str,
    ) -> Result<Value, MatterError> {
        self.call(
            "bridge.virtualWrite",
            json!({ "deviceId": device_id, "command": command }),
        )
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.kill_child();
        if let Some(handle) = self.stdout_reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_drain.take() {
            let _ = handle.join();
        }
    }
}

fn drain_stderr(pipe: ChildStderr) {
    let mut reader = pipe;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

fn read_stdout_lines(stdout: ChildStdout, tx: mpsc::Sender<StdoutMsg>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut line = String::new();
        match read_line_capped(&mut reader, &mut line, LINE_CAP) {
            Ok(0) => {
                let _ = tx.send(StdoutMsg::Closed);
                break;
            }
            Ok(_) => {
                if tx.send(StdoutMsg::Line(line)).is_err() {
                    break;
                }
            }
            Err(err) => {
                let _ = tx.send(StdoutMsg::Err(format!("matter sidecar read: {err}")));
                break;
            }
        }
    }
}

fn read_line_capped(
    reader: &mut impl BufRead,
    line: &mut String,
    cap: usize,
) -> Result<usize, String> {
    let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
    let n = reader
        .by_ref()
        .take(limit)
        .read_line(line)
        .map_err(|err| err.to_string())?;
    if line.len() > cap {
        return Err("message too large".into());
    }
    Ok(n)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatterError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for MatterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for MatterError {}

/// Shared lock so virtual-device tests do not fight over UDP ports.
#[cfg(test)]
pub(crate) static VIRTUAL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::use_key_store_for;
    use crate::harness::MemoryKeyStore;
    use std::process::Command;
    use std::sync::Arc;

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn ensure_node_modules() -> bool {
        let nm = repo_root().join("sidecars/matter-controller/node_modules/@matter/nodejs");
        if nm.is_dir() {
            return true;
        }
        let status = Command::new("npm")
            .args(["install", "--no-fund", "--no-audit"])
            .current_dir(repo_root().join("sidecars/matter-controller"))
            .status();
        matches!(status, Ok(s) if s.success())
    }

    #[test]
    fn jsonrpc_virtual_commission_read_and_bad_code() {
        let _guard = VIRTUAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if !ensure_node_modules() {
            eprintln!("skip: npm install for matter-controller failed");
            return;
        }
        let config = crate::harness::test_dir("matter-rpc-virtual");
        use_key_store_for(&config, Arc::new(MemoryKeyStore::new()));
        let launch = Launch::virtual_node(&repo_root());
        let mut client = Client::spawn(
            &launch,
            &config,
            Box::new(crate::matter::store::MemBackend::default()),
        )
        .expect("spawn virtual sidecar");

        let node = client
            .commission("34970112332")
            .expect("commission virtual device");
        assert!(!node.is_empty(), "node id");
        let on_off = client.read(&node, 1, "OnOff", "onOff").expect("read onOff");
        assert_eq!(on_off, Value::Bool(false));

        let err = client
            .commission("00000000000")
            .expect_err("bad code must fail");
        assert_eq!(err.code, "pase_failed", "{err:?}");
    }

    #[test]
    fn acceptance_virtual_bridge_onoff_write_reaches_backend() {
        use crate::tools::home_assistant::{HomeAssistantOps, TestHost};
        use std::sync::Mutex;

        struct FakeHa {
            calls: Mutex<Vec<String>>,
        }
        impl HomeAssistantOps for FakeHa {
            fn list_entities(&self, _: Option<&str>, _: Option<&str>) -> Result<String, String> {
                Ok(String::new())
            }
            fn get_state(&self, _: &str) -> Result<String, String> {
                Ok(String::new())
            }
            fn list_services(&self, _: Option<&str>) -> Result<String, String> {
                Ok(String::new())
            }
            fn call_service(
                &self,
                domain: &str,
                service: &str,
                entity_id: Option<&str>,
                _data: Option<&serde_json::Map<String, Value>>,
            ) -> Result<String, String> {
                self.calls.lock().unwrap().push(format!(
                    "call:{domain}.{service}:{}",
                    entity_id.unwrap_or("")
                ));
                Ok("ok".into())
            }
        }

        let _guard = VIRTUAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if !ensure_node_modules() {
            eprintln!("skip: npm install for matter-controller failed");
            return;
        }
        let fake_ha = Arc::new(FakeHa {
            calls: Mutex::new(Vec::new()),
        });
        let _ha = TestHost::set(fake_ha.clone());

        let config = crate::harness::test_dir("matter-bridge-virtual");
        use_key_store_for(&config, Arc::new(MemoryKeyStore::new()));
        let launch = Launch::virtual_node(&repo_root());
        let mut client = Client::spawn(
            &launch,
            &config,
            Box::new(crate::matter::store::MemBackend::default()),
        )
        .expect("spawn virtual sidecar");

        let status = client
            .bridge_start(
                &[BridgeDeviceSpec {
                    id: "light.kitchen".into(),
                    name: "Kitchen Light".into(),
                    kind: "light".into(),
                }],
                None,
                None,
            )
            .expect("start virtual bridge");
        assert!(status.running);
        assert!(status.qr_pairing_code.starts_with("MT:"));
        assert_eq!(status.endpoints, 1);

        client
            .bridge_virtual_write("light.kitchen", "On")
            .expect("virtual controller On write");
        assert_eq!(
            fake_ha.calls.lock().unwrap().as_slice(),
            &["call:light.turn_on:light.kitchen"]
        );

        let stopped = client.bridge_stop().expect("stop bridge");
        assert!(!stopped.running);
    }

    fn node_launch(script: &str) -> Launch {
        Launch {
            program: PathBuf::from("node"),
            args: vec!["-e".into(), script.into()],
            env: vec![],
            dir: None,
        }
    }

    fn connect_fake(label: &str, script: &str) -> Client {
        let config = crate::harness::test_dir(label);
        use_key_store_for(&config, Arc::new(MemoryKeyStore::new()));
        Client::connect(
            &node_launch(script),
            &config,
            Box::new(crate::matter::store::MemBackend::default()),
        )
        .expect("spawn fake sidecar")
    }

    #[test]
    fn sidecar_stderr_over_64kib_does_not_block_ready() {
        let script = r#"
            const fs = require('fs');
            fs.writeSync(2, 'x'.repeat(80 * 1024));
            fs.writeSync(1, '{"method":"ready"}\n');
            setInterval(() => {}, 1000);
        "#;
        let started = Instant::now();
        let config = crate::harness::test_dir("matter-rpc-stderr-flood");
        use_key_store_for(&config, Arc::new(MemoryKeyStore::new()));
        let client = Client::spawn(
            &node_launch(script),
            &config,
            Box::new(crate::matter::store::MemBackend::default()),
        )
        .expect("ready after stderr flood");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "stderr flood blocked ready for {:?}",
            started.elapsed()
        );
        drop(client);
    }

    #[test]
    fn stalled_sidecar_without_newline_hits_read_deadline() {
        let script = r#"
            const fs = require('fs');
            fs.writeSync(1, '{"method":"rea');
            setInterval(() => {}, 1000);
        "#;
        let mut client = connect_fake("matter-rpc-stall", script);
        let started = Instant::now();
        let err = client
            .wait_ready(Duration::from_millis(400))
            .expect_err("stalled sidecar must time out");
        assert_eq!(err, "matter sidecar read timeout");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "deadline was not enforced: {:?}",
            started.elapsed()
        );
        assert!(
            client.child.try_wait().ok().flatten().is_some(),
            "timeout must kill the sidecar"
        );
    }

    #[test]
    fn oversized_stdout_line_is_rejected() {
        let script = format!(
            r#"
            const fs = require('fs');
            fs.writeSync(1, 'x'.repeat({cap} + 8) + '\n');
            setInterval(() => {{}}, 1000);
            "#,
            cap = LINE_CAP
        );
        let mut client = connect_fake("matter-rpc-line-cap", &script);
        let err = client
            .wait_ready(Duration::from_secs(5))
            .expect_err("oversized line must fail");
        assert_eq!(err, "matter sidecar read: message too large");
    }
}
