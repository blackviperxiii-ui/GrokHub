use super::*;
use nyx_core::model_drop::{ModelFile, ModelOffer};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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
