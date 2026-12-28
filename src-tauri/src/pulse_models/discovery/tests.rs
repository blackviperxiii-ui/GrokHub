use super::*;
use nyx_core::pulse_models::visual::VisualTags;
use serde_json::json;
use std::cell::RefCell;

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn png(width: u32, height: u32, reverse: bool) -> Vec<u8> {
    let img = image::RgbImage::from_fn(width, height, |x, y| {
        let left = x * 2 < width;
        let top = y * 2 < height;
        let light = if reverse { !left } else { left };
        let v = match (light, top) {
            (true, true) => 240,
            (true, false) => 200,
            (false, true) => 30,
            (false, false) => 90,
        };
        image::Rgb([v, v, v])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[derive(Default)]
struct Fake {
    requests: RefCell<Vec<String>>,
}

impl DiscoveryNet for Fake {
    fn send(&self, req: &Request) -> Result<String, String> {
        self.requests.borrow_mut().push(req.url.clone());
        Ok(match req.provider {
            p3::Provider::Github => json!({"items": []}).to_string(),
            p3::Provider::Thingiverse => json!({"hits": [
                {"name": "Dragon stand", "public_url": "https://www.thingiverse.com/thing:1",
                 "thumbnail": "https://cdn.thingiverse.com/one.png", "creator": {"name": "maker"}},
                {"name": "Dragon-stand!", "public_url": "https://www.thingiverse.com/thing:2",
                 "creator": {"name": "MAKER"}}
            ]})
            .to_string(),
            p3::Provider::Cults3d => json!({"data": {"creationsSearchBatch": {"results": [
                {"name": "Lizard holder", "url": "https://cults3d.com/en/3d-model/art/lizard",
                 "illustrationImageUrl": "https://files.cults3d.com/two.png",
                 "creator": {"nick": "other"}, "price": null},
                {"name": "Dragon egg", "url": "https://cults3d.com/en/3d-model/art/egg",
                 "illustrationImageUrl": "https://files.cults3d.com/three.png",
                 "creator": {"nick": "other"}, "price": {"cents": 0}},
                {"name": "Premium dragon", "url": "https://cults3d.com/en/3d-model/art/premium",
                 "creator": {"nick": "other"}, "price": {"cents": 500}}
            ]}}})
            .to_string(),
            p3::Provider::MyMiniFactory => panic!("MyMiniFactory is not configured"),
        })
    }

    fn image(&self, url: &str) -> Result<Vec<u8>, String> {
        Ok(match url {
            "https://cdn.thingiverse.com/one.png" => png(90, 80, false),
            "https://files.cults3d.com/two.png" => png(180, 160, false),
            "https://files.cults3d.com/three.png" => png(90, 80, true),
            _ => panic!("unexpected image {url}"),
        })
    }
}

#[test]
fn discovery_posts_unique_free_models_and_learns_from_feedback() {
    let root = Temp(std::env::temp_dir().join(format!(
        "grokhub-print3d-desktop-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    let config = root.0.join("config");
    let downloads = root.0.join("Downloads");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    let file = downloads.join("dragon.obj");
    let obj = b"v 0 0 0\nv 20 0 0\nv 20 10 0\nv 0 10 5\nf 1 2 3\nf 1 3 4\n";
    std::fs::write(&file, obj).unwrap();
    std::thread::sleep(Duration::from_millis(2100));
    let mut index = ModelIndex::open(&config.join(DB_FILE)).unwrap();
    index.scan(Some(&downloads), &[]).unwrap();
    let model = index.models().unwrap().remove(0);
    index.save_render(&model, b"sheet", b"thumb", None).unwrap();
    index
        .tag_visual(&model, &mut |_, _| {
            VisualTags::parse(
                r#"{"subject":"dragon","style":"low poly","purpose":"decorative","print_technology":"fdm","tags":[]}"#,
            )
            .map(Some)
        })
        .unwrap();

    let now = nyx_core::now_ms();
    let model_file = nyx_core::model_drop::ModelFile {
        path: file,
        name: "dragon.obj".into(),
        bytes: obj.len() as u64,
    };
    let mut local = nyx_core::model_drop::ModelOffer {
        file: model_file.clone(),
        dims: Some([20.0, 10.0, 5.0]),
        thumb: None,
    }
    .card(None, now);
    super::super::prepare_card(&config, &index, &model_file, &mut local).unwrap();
    assert_eq!(
        local.pulse.traits,
        [
            "print3d:subject:dragon",
            "print3d:style:low poly",
            "print3d:tech:fdm"
        ]
    );
    assert!(crate::pulse::add_post(&config, local).unwrap());

    let config_json = json!({
        "thingiverse_token": "fake-thingiverse",
        "cults3d_username": "user",
        "cults3d_api_key": "fake-cults"
    });
    std::fs::write(config.join(p3::CONFIG_FILE), config_json.to_string()).unwrap();
    let settings = Settings::load_with(&config, |_| None).unwrap();
    let net = Fake::default();

    // Model detection is off until the user turns it on.
    assert_eq!(run(&config, &settings, now, &net).unwrap(), 0);
    assert!(net.requests.borrow().is_empty());

    std::fs::write(config.join("app.json"), r#"{"modelDrop":true}"#).unwrap();
    assert_eq!(run(&config, &settings, now, &net).unwrap(), 2);
    let cards = crate::pulse::cards(&config).unwrap();
    let mut found: Vec<_> = cards.iter().filter(|c| c.pulse.print3d.is_some()).collect();
    found.sort_by(|a, b| a.title.cmp(&b.title));
    assert_eq!(
        found.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
        ["Dragon egg", "Dragon stand"]
    );
    assert!(net.requests.borrow().iter().all(|u| !p3::outbound_only(u)));
    let stand = found[1].clone();
    assert!(crate::pulse_feed::images_dir(&config)
        .join(nyx_core::pulse::image_cache_name(
            "https://cdn.thingiverse.com/one.png"
        ))
        .is_file());

    let before = net.requests.borrow().len();
    assert_eq!(run(&config, &settings, now + 1000, &net).unwrap(), 0);
    assert_eq!(net.requests.borrow().len(), before);

    let day = crate::pulse::Day {
        date: "2026-12-27".into(),
        hour: 12,
        minute: 0,
    };
    crate::pulse::act(
        &config,
        &stand.id,
        crate::pulse::Act::Love,
        &day,
        now + 2000,
    )
    .unwrap();
    let signals = PulseSignals::load(&config, now + 2000);
    assert!(signals
        .taste_weights
        .get("print3d:subject:dragon")
        .is_some_and(|w| *w > 0.0));

    // Remove the posted cards entirely: persisted fingerprints still prevent repeats.
    crate::pulse::edit_cards(&config, &mut |cards| {
        let n = cards.len();
        cards.retain(|c| c.pulse.print3d.is_none());
        n - cards.len()
    })
    .unwrap();
    assert_eq!(
        run(&config, &settings, now + p3::INTERVAL_MS, &net).unwrap(),
        0
    );

    let local = crate::pulse::cards(&config)
        .unwrap()
        .into_iter()
        .find(|c| c.source_id.starts_with("model-drop:"))
        .unwrap();
    crate::pulse::act(
        &config,
        &local.id,
        crate::pulse::Act::Mute,
        &day,
        now + p3::INTERVAL_MS + 1000,
    )
    .unwrap();
    let signals = PulseSignals::load(&config, now + p3::INTERVAL_MS + 1000);
    assert_eq!(signals.muted_topics, ["dragon"]);
    let before = net.requests.borrow().len();
    assert_eq!(
        run(&config, &settings, now + 2 * p3::INTERVAL_MS, &net).unwrap(),
        0
    );
    assert_eq!(net.requests.borrow().len(), before);
}
