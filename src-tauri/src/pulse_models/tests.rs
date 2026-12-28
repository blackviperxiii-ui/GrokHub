use super::*;
use nyx_core::model_drop::{ModelFile, ModelOffer};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wait_for_files() {
    std::thread::sleep(Duration::from_millis(2100));
}

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGM4saABiBggFAA2jgehQDT1/wAAAABJRU5ErkJggg==";
const OBJ: &[u8] = b"v 0 0 0\nv 20 0 0\nv 20 10 0\nv 0 10 5\nf 1 2 3\nf 1 3 4\n";

#[test]
fn rendered_previews_and_tags_update_existing_and_new_cards() {
    let root = Temp(std::env::temp_dir().join(format!(
        "grokhub-pulse-visual-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    let config = root.0.join("config");
    let downloads = root.0.join("Downloads");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    let file = downloads.join("part1.obj");
    std::fs::write(&file, OBJ).unwrap();
    wait_for_files();
    let mut index = open(&config).unwrap();
    index.scan(Some(&downloads), &[]).unwrap();
    index.remember_downloads(&downloads).unwrap();

    let model_file = ModelFile {
        path: file.clone(),
        name: "part1.obj".into(),
        bytes: OBJ.len() as u64,
    };
    let card = ModelOffer {
        file: model_file.clone(),
        dims: Some([20.0, 10.0, 5.0]),
        thumb: None,
    }
    .card(None, 1_800_000_000_000);
    assert!(crate::pulse::add_post(&config, card).unwrap());

    // Detection is opt-in.
    assert!(next(&config).unwrap().is_none());
    std::fs::write(config.join("app.json"), r#"{"modelDrop":true}"#).unwrap();

    let job = next(&config).unwrap().unwrap();
    assert_eq!(job.kind, PendingKind::Render);
    assert_eq!(job.format, "obj");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(job.bytes_base64.unwrap())
            .unwrap(),
        OBJ
    );
    assert!(save_render(&config, &job.hash, "obj", "bad", PNG, None).is_err());
    save_render(&config, &job.hash, "obj", PNG, PNG, None).unwrap();

    let key = visual::thumbnail_key(&job.hash);
    let cards = crate::pulse::cards(&config).unwrap();
    assert_eq!(cards[0].pulse.image_urls, vec![key.clone()]);
    let stored =
        crate::pulse_feed::images_dir(&config).join(nyx_core::pulse::image_cache_name(&key));
    assert_eq!(
        std::fs::read(&stored).unwrap(),
        visual::decode_png(PNG).unwrap()
    );

    // No vision model: the preview remains and tagging can be retried.
    assert!(!tag(&config, &job.hash, "obj", &mut |_, _| Ok(None)).unwrap());
    assert_eq!(index.visual(&job.hash).unwrap().tags, None);
    assert_eq!(
        crate::pulse::cards(&config).unwrap()[0].pulse.image_urls,
        vec![key.clone()]
    );

    let reply = r#"{"subject":"wedge","style":"simple","purpose":"functional","print_technology":"fdm","tags":["support"]}"#;
    assert!(
        tag(&config, &job.hash, "obj", &mut |_, _| VisualTags::parse(
            reply
        )
        .map(Some))
        .unwrap()
    );
    assert!(tag(&config, &job.hash, "obj", &mut |_, _| panic!(
        "cached tags were recomputed"
    ))
    .unwrap());
    let cards = crate::pulse::cards(&config).unwrap();
    let body = cards[0].body.clone().unwrap();
    assert!(body.ends_with("Identified as wedge (simple, functional, FDM). Tags: support."));
    assert_eq!(sync_cards(&config, &index, None).unwrap(), 0);

    // A new card for the same content starts with the cached preview.
    let mut copy = model_file;
    copy.name = "copy.obj".into();
    copy.path = downloads.join("copy.obj");
    std::fs::write(&copy.path, OBJ).unwrap();
    wait_for_files();
    index.scan(Some(&downloads), &[]).unwrap();
    let mut card = ModelOffer {
        file: copy.clone(),
        dims: None,
        thumb: None,
    }
    .card(None, 1_800_000_000_001);
    prepare_card(&config, &index, &copy, &mut card).unwrap();
    assert_eq!(card.pulse.image_urls, vec![key]);
    assert!(card.body.unwrap().contains("Identified as wedge"));
}

#[test]
fn cards_wait_for_completed_downloads_and_follow_resumed_writes() {
    use std::collections::BTreeSet;
    use std::io::Write as _;

    let root = Temp(std::env::temp_dir().join(format!(
        "grokhub-pulse-download-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    )));
    let config = root.0.join("config");
    let downloads = root.0.join("Downloads");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::write(config.join("app.json"), r#"{"modelDrop":true}"#).unwrap();
    let mut seen = BTreeSet::new();
    let now = 1_800_000_000_000;
    assert_eq!(
        crate::pc_files_run::models_tick(&config, &downloads, &mut seen, true, now, None),
        0
    );

    // The download writes directly to its final name and is detected midway.
    let file = downloads.join("part1.obj");
    let partial = b"v 0 0 0\nv 20 0 0\nv 20 10 0\nf 1 2 3\n";
    std::fs::write(&file, partial).unwrap();
    assert_eq!(
        crate::pc_files_run::models_tick(&config, &downloads, &mut seen, false, now + 20_000, None),
        1
    );
    let index = open(&config).unwrap();
    let source = "model-drop:part1.obj";
    assert_eq!(index.card_model(source).unwrap(), None);
    assert!(next(&config).unwrap().is_none());
    assert!(crate::pulse::cards(&config).unwrap()[0]
        .pulse
        .image_urls
        .is_empty());

    // Complete the first part and let the download pause.
    let mut out = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    out.write_all(b"v 0 10 5\nf 1 3 4\n").unwrap();
    drop(out);
    wait_for_files();
    crate::pc_files_run::models_tick(&config, &downloads, &mut seen, false, now + 40_000, None);
    let paused_hash = index.indexed_path(&file).unwrap().unwrap().hash;
    assert_eq!(
        index.card_model(source).unwrap(),
        Some((paused_hash.clone(), "obj".into()))
    );
    save_render(&config, &paused_hash, "obj", PNG, PNG, None).unwrap();
    let first_reply = r#"{"subject":"wedge","style":"simple","purpose":"functional","print_technology":"fdm","tags":["support"]}"#;
    assert!(tag(&config, &paused_hash, "obj", &mut |_, _| {
        VisualTags::parse(first_reply).map(Some)
    })
    .unwrap());

    // The download resumes after the pause and finishes.
    let mut out = std::fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap();
    out.write_all(b"v 80 0 0\nf 2 3 5\n").unwrap();
    drop(out);
    crate::pc_files_run::models_tick(&config, &downloads, &mut seen, false, now + 60_000, None);
    assert_eq!(
        index.card_model(source).unwrap(),
        Some((paused_hash.clone(), "obj".into())),
        "the resumed download has not settled"
    );
    assert!(next(&config).unwrap().is_none());

    wait_for_files();
    // Reopen the index to check that the pending state survives a restart.
    drop(index);
    crate::pc_files_run::models_tick(&config, &downloads, &mut seen, false, now + 80_000, None);
    let index = open(&config).unwrap();
    let hash = index.indexed_path(&file).unwrap().unwrap().hash;
    assert_ne!(hash, paused_hash);
    assert_eq!(
        index.card_model(source).unwrap(),
        Some((hash.clone(), "obj".into()))
    );
    let card = crate::pulse::cards(&config).unwrap().remove(0);
    assert!(card.pulse.image_urls.is_empty());
    assert_eq!(
        card.body.as_deref(),
        Some(
            "1 KB, 80 × 10 × 5 (OBJ units). Get a print profile, or move it to your models folder."
        )
    );

    let job = next(&config).unwrap().unwrap();
    assert_eq!(job.kind, PendingKind::Render);
    assert_eq!(job.hash, hash);
    save_render(&config, &hash, "obj", PNG, PNG, None).unwrap();
    let reply = r#"{"subject":"bracket","style":"angular","purpose":"functional","print_technology":"fdm","tags":["mount"]}"#;
    assert!(tag(&config, &hash, "obj", &mut |_, _| {
        VisualTags::parse(reply).map(Some)
    })
    .unwrap());
    let cards = crate::pulse::cards(&config).unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(
        cards[0].pulse.image_urls,
        vec![visual::thumbnail_key(&hash)]
    );
    assert_eq!(
        cards[0].body.as_deref(),
        Some(
            "1 KB, 80 × 10 × 5 (OBJ units). Get a print profile, or move it to your models folder. Identified as bracket (angular, functional, FDM). Tags: mount."
        )
    );

    // Removing the file keeps the card's last preview.
    std::fs::remove_file(&file).unwrap();
    crate::pc_files_run::models_tick(&config, &downloads, &mut seen, false, now + 100_000, None);
    assert_eq!(
        index.card_model(source).unwrap(),
        Some((hash.clone(), "obj".into()))
    );
    assert_eq!(
        crate::pulse::cards(&config).unwrap()[0].pulse.image_urls,
        vec![visual::thumbnail_key(&hash)]
    );
}
