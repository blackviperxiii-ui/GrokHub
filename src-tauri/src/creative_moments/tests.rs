use super::*;
use base64::Engine as _;
use nyx_agent::route::local_scale::Room;
use nyx_core::local_profile::PowerInfo;
use nyx_core::local_setup::{self, ModelKind};
use nyx_core::model_download as md;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;

static SERIAL: Mutex<()> = Mutex::new(());
const CHAT: &str = "shell-creative-test";

fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(4, 4, image::Rgb([40, 160, 90])))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn idle() -> Signals {
    Signals {
        idle_secs: Some(300),
        power: Some(PowerInfo {
            battery: false,
            on_ac: true,
            percent: Some(100),
            power_saver: false,
        }),
        external_gpu_pct: Some(5),
        ..Default::default()
    }
}

struct Fixture {
    dir: PathBuf,
    now: Cell<u64>,
    unsafe_picture: Cell<bool>,
    checked: Cell<u32>,
    cancel_on_check: Cell<Option<Action>>,
    advance_on_check: Cell<u64>,
    cloud_calls: Arc<AtomicUsize>,
    _serial: MutexGuard<'static, ()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Cloud {
    calls: Arc<AtomicUsize>,
}

impl nyx_agent::ImagineApi for Cloud {
    fn post_json(&self, path: &str, body: &serde_json::Value) -> Result<serde_json::Value, String> {
        assert_eq!(path, "images/generations");
        assert_eq!(body["model"], "grok-imagine-image");
        assert_eq!(body["n"], 1);
        assert!(!body["prompt"].as_str().unwrap().contains("private-note"));
        self.calls.fetch_add(1, Ordering::SeqCst);
        let data = base64::engine::general_purpose::STANDARD.encode(png());
        Ok(serde_json::json!({"data": [{"url": format!("data:image/png;base64,{data}")}]}))
    }

    fn get_json(&self, _path: &str) -> Result<serde_json::Value, String> {
        Err("unexpected request".into())
    }
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

impl Fixture {
    fn new() -> Self {
        let serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "grokhub-creative-{}-{}",
            std::process::id(),
            nyx_core::new_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let now = nyx_core::now_ms();
        let noon = now / cm::DAY_MS * cm::DAY_MS + 6 * cm::HOUR_MS;
        let f = Self {
            dir,
            now: Cell::new(noon),
            unsafe_picture: Cell::new(false),
            checked: Cell::new(0),
            cancel_on_check: Cell::new(None),
            advance_on_check: Cell::new(0),
            cloud_calls: Arc::new(AtomicUsize::new(0)),
            _serial: serial,
        };
        let d = &f.dir;
        let _config = nyx_agent::perm::ConfigGuard::set(d);
        let mut s = crate::settings::load(d);
        s.behavior.quiet_start = String::new();
        s.behavior.quiet_end = String::new();
        crate::settings::save(d, &s).unwrap();

        nyx_agent::ensure_background_chat(CHAT, "", "", "Weekend").unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(nyx_agent::session_file(CHAT).unwrap())
            .unwrap();
        writeln!(
            file,
            "{}",
            serde_json::json!({"type":"message","role":"user","content":[{"type":"input_text","text":"I played chess today, private-note"}]})
        )
        .unwrap();

        let models = d.join("models");
        let model = local_setup::model_by_id("z-image-turbo-q4_k").unwrap();
        let guard = local_setup::local_models()
            .iter()
            .find(|m| m.kind == ModelKind::ImageGuard)
            .unwrap();
        for m in [model, guard] {
            let into = md::kind_dir(&models, m.kind);
            write(&md::final_path(&into, m), b"test model");
            for p in m.parts {
                write(&into.join(p.file), b"test model");
            }
        }
        write(&nyx_core::runtime_download::server_path(d), b"test engine");
        let cli = nyx_core::image_engine::cli_path(d);
        write(
            &cli,
            br#"#!/bin/sh
here=${0%/*}
echo run >> "$here/runs"
out=
while [ $# -gt 0 ]; do
 case "$1" in
 -p) printf '%s\n' "$2" >> "$here/prompts"; shift 2;;
 -o) out=$2; shift 2;;
 *) shift;;
 esac
done
if [ -f "$here/fail" ]; then echo failed >&2; exit 1; fi
if [ -f "$here/block" ]; then
 echo $$ > "$here/started"
 exec sleep 30
fi
cp "$here/fixture.png" "$out"
"#,
        );
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        write(
            &f.engine("version.txt"),
            nyx_core::image_engine::VERSION.as_bytes(),
        );
        write(&f.engine("fixture.png"), &png());
        f
    }

    fn engine(&self, name: &str) -> PathBuf {
        nyx_core::image_engine::SD_CPP.dir(&self.dir).join(name)
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.engine("runs"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn pictures(&self) -> Vec<String> {
        let _config = nyx_agent::perm::ConfigGuard::set(&self.dir);
        let info = nyx_agent::load_session(CHAT).unwrap();
        crate::history::lines(&info)
            .into_iter()
            .filter_map(|l| l.picture)
            .collect()
    }

    fn act(&self, action: Action) {
        act(&self.dir, action).unwrap();
    }

    fn advance(&self, ms: u64) {
        self.now.set(self.now.get() + ms);
    }

    fn run(&self) -> Option<Delivered> {
        self.run_with(&idle(), 12_000)
    }

    fn run_with(&self, signal: &Signals, vram: u64) -> Option<Delivered> {
        self.run_busy(signal, vram, &|| false)
    }

    fn run_busy(&self, signal: &Signals, vram: u64, busy: &dyn Fn() -> bool) -> Option<Delivered> {
        let room = || {
            Some(Room {
                free_vram_mb: Some(vram),
                free_ram_mb: 32_000,
                cpu_busy_pct: None,
                on_battery: false,
                unified: false,
            })
        };
        let judge =
            |_: &Path, picture: &Path, _: &local_setup::LocalModel, _: &dyn Fn() -> bool| {
                assert!(picture.is_file());
                assert!(nyx_core::local_governor::VRAM.owned_here());
                self.checked.set(self.checked.get() + 1);
                self.advance(self.advance_on_check.take());
                if let Some(action) = self.cancel_on_check.take() {
                    self.act(action);
                }
                Ok(self.unsafe_picture.get())
            };
        let calls = self.cloud_calls.clone();
        let cx = Context {
            dir: &self.dir,
            models_dir: Some(self.dir.join("models")),
            offset: 0,
            now: &|| self.now.get(),
            busy,
            signals: &|| signal.clone(),
            interrupted: &|| false,
            cloud: &|| {
                Ok(Box::new(Cloud {
                    calls: calls.clone(),
                }) as Box<dyn nyx_agent::ImagineApi>)
            },
            engines: Engines {
                room: &room,
                judge: &judge,
            },
        };
        tick(&cx).unwrap()
    }

    fn staged(&self) -> usize {
        std::fs::read_dir(crate::imagine::media_dir(&self.dir))
            .map(|r| r.count())
            .unwrap_or(0)
    }
}

#[test]
fn idle_computer_shares_a_checked_picture_in_the_inspiring_chat() {
    let f = Fixture::new();
    assert_eq!(f.run(), None);
    assert_eq!(f.runs(), 0);
    f.act(Action::Enable);

    let mut active = idle();
    active.idle_secs = Some(299);
    assert_eq!(f.run_with(&active, 12_000), None);
    let mut battery = idle();
    battery.power.as_mut().unwrap().on_ac = false;
    assert_eq!(f.run_with(&battery, 12_000), None);
    let mut gpu = idle();
    gpu.external_gpu_pct = Some(15);
    assert_eq!(f.run_with(&gpu, 12_000), None);
    assert_eq!(f.run_busy(&idle(), 12_000, &|| true), None);
    assert_eq!(f.runs(), 0);

    let d = f.run().expect("a shared picture");
    assert_eq!(d.conversation_id, CHAT);
    assert_eq!(
        d.caption,
        "A little game world, inspired by your recent games."
    );
    assert_eq!(f.pictures(), vec![d.picture.clone()]);
    assert_eq!(std::fs::read(&d.picture).unwrap(), png());
    assert_eq!(f.checked.get(), 1);
    assert!(crate::imagine::chat_picture(&f.dir, &d.picture, &|_| true)
        .unwrap()
        .starts_with("data:image/png;base64,"));
    let prompt = std::fs::read_to_string(f.engine("prompts")).unwrap();
    assert!(prompt.contains("floating island"));
    assert!(!prompt.contains("private-note"));
    assert_eq!(f.staged(), 0);

    // The daily limit allows two pictures, six hours apart.
    f.advance(cm::HOUR_MS);
    assert_eq!(f.run(), None);
    f.advance(5 * cm::HOUR_MS);
    assert!(f.run().is_some());
    f.advance(6 * cm::HOUR_MS);
    assert_eq!(f.run(), None);
    assert_eq!(f.runs(), 2);

    chats_deleted(&f.dir, &[CHAT.to_string()]);
    assert_eq!(load(&f.dir).unwrap().latest, None);
}

#[test]
fn unsafe_pictures_and_missing_safety_checker_share_nothing() {
    let f = Fixture::new();
    f.act(Action::Enable);
    f.act(Action::CloudOn);
    f.unsafe_picture.set(true);
    assert_eq!(f.run(), None);
    assert_eq!(f.runs(), 1);
    assert_eq!(f.checked.get(), 1);
    assert!(f.pictures().is_empty());
    assert_eq!(f.staged(), 0);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 0);

    let models = f.dir.join("models");
    let guard = local_setup::local_models()
        .iter()
        .find(|m| m.kind == ModelKind::ImageGuard)
        .unwrap();
    std::fs::remove_file(md::final_path(&md::kind_dir(&models, guard.kind), guard)).unwrap();
    f.unsafe_picture.set(false);
    f.advance(cm::HOUR_MS);
    assert_eq!(f.run(), None);
    assert_eq!(f.runs(), 1);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn turning_it_off_discards_a_picture_in_progress() {
    let f = Fixture::new();
    f.act(Action::Enable);
    f.act(Action::CloudOn);
    f.cancel_on_check.set(Some(Action::Mute));
    assert_eq!(f.run(), None);
    assert_eq!(f.checked.get(), 1);
    assert!(f.pictures().is_empty());
    assert_eq!(f.staged(), 0);
    f.advance(2 * cm::HOUR_MS);
    assert_eq!(f.run(), None);
    assert_eq!(f.runs(), 1);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 0);
    f.act(Action::Enable);
    assert!(f.run().is_some());
}

#[test]
fn the_question_is_asked_until_yes_or_no_is_saved() {
    let f = Fixture::new();
    // The wire shape the window reads: no limits, spending or snooze.
    let shown = || serde_json::to_value(view(&f.dir).unwrap()).unwrap();
    assert_eq!(
        shown(),
        serde_json::json!({"enabled": false, "cloud": false, "answered": false, "cloudImageCents": 2})
    );
    f.act(Action::Mute);
    assert_eq!(
        shown(),
        serde_json::json!({"enabled": false, "cloud": false, "answered": true, "cloudImageCents": 2})
    );
    // A memory wipe keeps the answer.
    clear(&f.dir).unwrap();
    assert_eq!(shown()["answered"], true);
    f.act(Action::Enable);
    assert_eq!(shown()["enabled"], true);
}

#[test]
fn graphics_memory_is_exclusive_and_a_local_model_stops_the_picture() {
    let f = Fixture::new();
    f.act(Action::Enable);
    assert_eq!(f.run_with(&idle(), 100), None);
    assert_eq!(f.runs(), 0);
    f.advance(cm::HOUR_MS);

    let model = nyx_core::local_governor::VRAM.enter_model(true).unwrap();
    assert_eq!(f.run(), None);
    assert_eq!(f.runs(), 0);
    drop(model);
    f.advance(cm::HOUR_MS);

    write(&f.engine("block"), b"");
    let started = f.engine("started");
    let waiter = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(10);
        while !started.is_file() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid = std::fs::read_to_string(&started).unwrap();
        let _permit = nyx_core::local_governor::VRAM.enter_model(true).unwrap();
        pid.trim().to_string()
    });
    assert_eq!(f.run(), None);
    let pid = waiter.join().unwrap();
    #[cfg(target_os = "linux")]
    assert!(!Path::new("/proc").join(pid).exists());
    #[cfg(not(target_os = "linux"))]
    let _ = pid;
    assert_eq!(f.runs(), 1);
    assert_eq!(f.checked.get(), 0);
    assert!(f.pictures().is_empty());
    assert_eq!(f.staged(), 0);
}

#[test]
fn cloud_fallback_requires_opt_in_and_ignores_limits_saved_by_earlier_builds() {
    let f = Fixture::new();
    std::fs::remove_file(nyx_core::image_engine::cli_path(&f.dir)).unwrap();
    f.act(Action::Enable);
    assert_eq!(f.run(), None);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 0);

    f.act(Action::CloudOn);
    // An earlier build's file: limits of zero and a month already spent.
    let path = f.dir.join(cm::FILE_NAME);
    let mut old: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let day = crate::nudges::local_day(f.now.get(), 0);
    old["dailyCapCents"] = 0.into();
    old["monthlyCapCents"] = 0.into();
    old["charges"] = serde_json::json!([{"day": day, "cents": 40}]);
    std::fs::write(&path, old.to_string()).unwrap();

    let first = f.run().expect("a cloud picture");
    assert_eq!(f.pictures(), vec![first.picture]);
    assert_eq!(f.checked.get(), 1);
    f.advance(6 * cm::HOUR_MS);
    assert!(f.run().is_some());
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 2);
    // Two shared pictures are still enough for one day.
    f.advance(6 * cm::HOUR_MS);
    assert_eq!(f.run(), None);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 2);

    f.act(Action::CloudOff);
    f.advance(cm::DAY_MS);
    assert_eq!(f.run(), None);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn rejected_cloud_pictures_wait_an_hour_and_stop_after_four() {
    let f = Fixture::new();
    std::fs::remove_file(nyx_core::image_engine::cli_path(&f.dir)).unwrap();
    f.act(Action::Enable);
    f.act(Action::CloudOn);
    f.unsafe_picture.set(true);
    let mut requests = Vec::new();
    for _ in 0..6 {
        assert_eq!(f.run(), None);
        // Asking again at once sends nothing.
        assert_eq!(f.run(), None);
        requests.push(f.cloud_calls.load(Ordering::SeqCst));
        f.advance(cm::HOUR_MS);
    }
    assert_eq!(requests, vec![1, 2, 3, 4, 4, 4]);
    assert!(f.pictures().is_empty());
}

#[test]
fn a_failed_local_picture_uses_cloud_only_when_it_is_on() {
    let f = Fixture::new();
    write(&f.engine("fail"), b"");
    f.act(Action::Enable);
    assert_eq!(f.run(), None);
    assert_eq!(f.runs(), 1);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 0);

    f.act(Action::CloudOn);
    f.advance(cm::HOUR_MS);
    assert!(f.run().is_some());
    assert_eq!(f.runs(), 2);
    assert_eq!(f.cloud_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn quiet_hours_that_begin_during_generation_prevent_sharing() {
    let f = Fixture::new();
    f.act(Action::Enable);
    {
        let _config = nyx_agent::perm::ConfigGuard::set(&f.dir);
        let mut s = crate::settings::load(&f.dir);
        s.behavior.quiet_start = "07:00".into();
        s.behavior.quiet_end = "08:00".into();
        crate::settings::save(&f.dir, &s).unwrap();
    }
    f.advance_on_check.set(cm::HOUR_MS);
    assert_eq!(f.run(), None);
    assert_eq!(f.checked.get(), 1);
    assert!(f.pictures().is_empty());
    assert_eq!(f.staged(), 0);
    assert_eq!(load(&f.dir).unwrap().delivered_today, 0);

    f.advance(cm::HOUR_MS);
    assert!(f.run().is_some());
    assert_eq!(f.pictures().len(), 1);
}

#[test]
fn macos_gpu_reading_uses_the_busiest_accelerator() {
    let text = r#""PerformanceStatistics" = {"Device Utilization %"=4,"Renderer Utilization %"=90}
"PerformanceStatistics" = {"Device Utilization %"=23}"#;
    assert_eq!(macos_gpu_pct(text), Some(23));
    assert_eq!(macos_gpu_pct(r#"{"Device Utilization %"=0}"#), Some(0));
    assert_eq!(macos_gpu_pct("no accelerator"), None);
}
