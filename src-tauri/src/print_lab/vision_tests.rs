use super::*;
use base64::Engine;
use nyx_core::creality::{Fleet, FleetPrinter, Link, Ports};

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn save(dir: &Path, ip: &str) {
    let mut fleet = Fleet::load(dir).unwrap();
    fleet.put(FleetPrinter {
        name: "K2 Plus".into(),
        link: Link::Lan {
            ip: ip.parse().unwrap(),
            ports: Ports::default(),
        },
        key: None,
    });
    fleet.save(dir).unwrap();
}

#[test]
fn sessions_require_opt_in_and_end_when_stopped_or_printer_changes() {
    let dir = Dir(std::env::temp_dir().join(format!(
        "print-lab-vision-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    std::fs::create_dir_all(&dir.0).unwrap();
    save(&dir.0, "127.0.0.1");
    assert_eq!(
        start(&dir.0, "K2 Plus", VisionConfig::default()).unwrap_err(),
        ENDED
    );

    let config = VisionConfig {
        enabled: true,
        ..VisionConfig::default()
    };
    let id = start(&dir.0, "K2 Plus", config.clone()).unwrap();
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(4, 4)
        .write_to(&mut image, image::ImageFormat::Jpeg)
        .unwrap();
    let jpeg = base64::engine::general_purpose::STANDARD.encode(image.into_inner());
    let job = VisionJob {
        state: "printing".into(),
        file: Some("plate.gcode".into()),
        ..VisionJob::default()
    };
    let status = frame(&dir.0, &id, job.clone(), Some(jpeg.clone()), false).unwrap();
    assert_eq!(status.frames, 1);
    assert_eq!(status.alert, None);
    // Nothing is announced for a session with no alert, or one that ended.
    assert_eq!(alert_notice(&dir.0, &id), Ok(None));
    assert_eq!(alert_notice(&dir.0, "vision-0"), Err(ENDED.to_string()));

    let invalid = frame(&dir.0, &id, job.clone(), Some("AAAA".into()), false);
    assert_eq!(
        invalid.unwrap_err(),
        "The camera snapshot isn't a valid JPEG."
    );

    let other = dir.0.join("other");
    assert_eq!(
        frame(&other, &id, job.clone(), Some(jpeg.clone()), false).unwrap_err(),
        ENDED
    );

    save(&dir.0, "127.0.0.2");
    assert_eq!(
        frame(&dir.0, &id, job.clone(), Some(jpeg.clone()), false).unwrap_err(),
        "The saved printer changed. Turn the vision failure guard on again."
    );

    let id = start(&dir.0, "K2 Plus", config).unwrap();
    stop(&dir.0, &id);
    assert_eq!(
        frame(&dir.0, &id, job, Some(jpeg), false).unwrap_err(),
        ENDED
    );
}

#[test]
fn the_model_list_names_each_installed_vision_model_once() {
    let model = |name: &str, source, vision, blocked: Option<&str>| FoundModel {
        name: name.into(),
        path: PathBuf::from("/m").join(name),
        bytes: 1,
        source,
        sha256: None,
        blocked: blocked.map(str::to_string),
        vision,
    };
    let found = [
        model(
            "maker/Look-GGUF/Look-8B-Q4_K_M.gguf",
            Source::LmStudio,
            true,
            None,
        ),
        model("Look-8B-Q4_K_M.gguf", Source::Folder, true, None),
        model("eyes:8b", Source::Ollama, true, None),
        model("Big-VL-00001-of-00002.gguf", Source::Folder, true, None),
        model("Big-VL-00002-of-00002.gguf", Source::Folder, true, None),
        model("Text-7B.gguf", Source::Folder, false, None),
        model("Bad-VL.gguf", Source::Folder, true, Some("Blocked")),
        model("Look-8B-mmproj-F16.gguf", Source::Folder, true, None),
    ];
    assert_eq!(
        vision_names(&found),
        ["Big-VL", "eyes:8b", "Look-8B-Q4_K_M"]
    );
    assert_eq!(vision_names(&[]), Vec::<String>::new());
}
