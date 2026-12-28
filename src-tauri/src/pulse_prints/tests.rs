use super::*;
use serde_json::json;
use std::cell::RefCell;
use std::path::PathBuf;

const OBJ: &[u8] = b"v 0 0 0\nv 20 0 0\nv 20 10 0\nv 0 10 5\nf 1 2 3\nf 1 3 4\n";

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "grokhub-pulse-prints-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        std::fs::create_dir_all(p.join("config")).unwrap();
        Self(p)
    }
    fn config(&self) -> PathBuf {
        self.0.join("config")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn card(provider: Provider, title: &str, url: &str, tech: &str) -> UpdateCard {
    p3::discovery_card(
        &p3::Discovery {
            provider,
            title: title.into(),
            creator: "maker".into(),
            url: url.into(),
            description: "A printable model".into(),
            thumbnail: None,
            price: p3::Price::Free,
            traits: vec![
                "print3d:subject:dragon".into(),
                format!("print3d:tech:{tech}"),
            ],
            dhash: None,
            subject: "dragon".into(),
            score: 1.0,
            features: vec![],
        },
        nyx_core::now_ms(),
    )
}

type Seen = (String, Vec<(String, String)>);

#[derive(Default)]
struct Fake {
    seen: RefCell<Vec<Seen>>,
    bad: bool,
}

impl Net for Fake {
    fn get(&self, url: &str, headers: &[(String, String)], _cap: u64) -> Result<Vec<u8>, String> {
        self.seen
            .borrow_mut()
            .push((url.to_string(), headers.to_vec()));
        let model = || {
            if self.bad {
                b"<html>Sign in</html>".to_vec()
            } else {
                OBJ.to_vec()
            }
        };
        match url {
            "https://api.github.com/repos/maker/models/git/trees/HEAD?recursive=1" => Ok(json!({
                "sha": "abc123",
                "tree": [
                    {"path": "README.md", "type": "blob", "mode": "100644", "size": 10},
                    {"path": "dragon.stl", "type": "blob", "mode": "120000", "size": 10},
                    {"path": "base.obj", "type": "blob", "mode": "100644", "size": 80},
                    {"path": "parts/my dragon.obj", "type": "blob", "mode": "100644", "size": 80}
                ]
            })
            .to_string()
            .into_bytes()),
            "https://api.thingiverse.com/things/42/files" => Ok(json!([
                {"name": "manual.pdf", "download_url": "https://cdn.thingiverse.com/manual.pdf"},
                {"name": "dragon.obj", "download_url": "https://api.thingiverse.com/files/7/download"}
            ])
            .to_string()
            .into_bytes()),
            "https://raw.githubusercontent.com/maker/models/HEAD/parts/my%20dragon.obj"
            | "https://api.thingiverse.com/files/7/download" => Ok(model()),
            _ => Err(format!("unexpected request: {url}")),
        }
    }
}

fn settings() -> Result<p3::Settings, String> {
    Ok(p3::Settings {
        thingiverse_token: "fake-thingiverse".into(),
        ..Default::default()
    })
}

fn library(config: &Path) -> PathBuf {
    crate::print_lab::models_folder(config).unwrap()
}

#[test]
fn github_model_is_saved_without_overwriting_and_reopened_offline() {
    let t = Temp::new("github");
    let config = t.config();
    let dir = library(&config);
    std::fs::write(dir.join("my dragon.obj"), b"existing model").unwrap();
    let c = card(
        Provider::Github,
        "my dragon",
        "https://github.com/maker/models",
        "fdm",
    );
    let net = Fake::default();
    assert_eq!(
        prepare(&config, &c, &settings, &net).unwrap(),
        Prepared::Model("my dragon (2).obj".into())
    );
    assert_eq!(
        std::fs::read(dir.join("my dragon.obj")).unwrap(),
        b"existing model"
    );
    assert_eq!(std::fs::read(dir.join("my dragon (2).obj")).unwrap(), OBJ);
    assert_eq!(net.seen.borrow().len(), 2);

    assert_eq!(
        prepare(&config, &c, &settings, &net).unwrap(),
        Prepared::Model("my dragon (2).obj".into())
    );
    assert_eq!(net.seen.borrow().len(), 2);

    std::fs::remove_file(dir.join("my dragon (2).obj")).unwrap();
    assert_eq!(
        prepare(&config, &c, &settings, &net).unwrap(),
        Prepared::Model("my dragon (2).obj".into())
    );
    assert_eq!(net.seen.borrow().len(), 4);
}

#[test]
fn thingiverse_token_is_sent_only_to_its_api() {
    let t = Temp::new("thingiverse");
    let config = t.config();
    let c = card(
        Provider::Thingiverse,
        "Dragon",
        "https://www.thingiverse.com/thing:42",
        "fdm",
    );
    let net = Fake::default();
    assert_eq!(
        prepare(&config, &c, &settings, &net).unwrap(),
        Prepared::Model("dragon.obj".into())
    );
    let seen = net.seen.borrow();
    assert_eq!(seen.len(), 2);
    assert!(seen[0]
        .1
        .contains(&("authorization".into(), "Bearer fake-thingiverse".into())));
    assert_eq!(
        seen[1].1,
        vec![(
            "authorization".to_string(),
            "Bearer fake-thingiverse".to_string()
        )]
    );
    assert_eq!(
        std::fs::read(library(&config).join("dragon.obj")).unwrap(),
        OBJ
    );

    for url in [
        "https://cdn.thingiverse.com/dragon.obj",
        "http://api.thingiverse.com/files/7/download",
        "https://api.thingiverse.com.example.com/files/7/download",
        "https://api.thingiverse.com:8443/files/7/download",
    ] {
        let file = view::RemoteFile {
            name: "dragon.obj".into(),
            url: url.into(),
        };
        assert!(view::download_headers(&c, &settings().unwrap(), &file).is_empty());
    }
}

#[test]
fn failed_downloads_save_nothing_and_other_providers_ask_for_a_file() {
    let t = Temp::new("fallback");
    let config = t.config();
    let c = card(
        Provider::Thingiverse,
        "Dragon",
        "https://www.thingiverse.com/thing:42",
        "fdm",
    );
    let bad = Fake {
        bad: true,
        ..Default::default()
    };
    assert_eq!(
        prepare(&config, &c, &settings, &bad).unwrap_err(),
        "The downloaded or selected file is not a readable 3D model."
    );
    assert_eq!(std::fs::read_dir(library(&config)).unwrap().count(), 0);

    let net = Fake::default();
    let mut paid = c.clone();
    paid.pulse.print3d.as_mut().unwrap().price = p3::Price::Paid;
    let cults = card(
        Provider::Cults3d,
        "Dragon egg",
        "https://cults3d.com/en/3d-model/art/egg",
        "resin",
    );
    for c in [&paid, &cults] {
        assert_eq!(
            prepare(&config, c, &settings, &net).unwrap(),
            Prepared::ChooseFile
        );
    }
    assert!(net.seen.borrow().is_empty());
}

#[cfg(desktop)]
#[test]
fn pulse_page_shows_printer_badges_and_opens_downloaded_models() {
    let t = Temp::new("local");
    let config = t.config();
    let downloads = t.0.join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let file = downloads.join("dragon.obj");
    std::fs::write(&file, OBJ).unwrap();
    let huge = downloads.join("wall.obj");
    let big = b"v 0 0 0\nv 400 0 0\nv 400 10 0\nf 1 2 3\n";
    std::fs::write(&huge, big).unwrap();
    // The index also checks the file's change time, which cannot be backdated.
    std::thread::sleep(Duration::from_millis(2100));
    let mut index =
        nyx_core::pulse_models::ModelIndex::open(&config.join(nyx_core::pulse_models::DB_FILE))
            .unwrap();
    index.scan(Some(&downloads), &[]).unwrap();

    let now = nyx_core::now_ms();
    let mut locals = Vec::new();
    for (path, name, bytes) in [(&file, "dragon.obj", OBJ), (&huge, "wall.obj", &big[..])] {
        let model_file = nyx_core::model_drop::ModelFile {
            path: path.clone(),
            name: name.into(),
            bytes: bytes.len() as u64,
        };
        let mut local = nyx_core::model_drop::ModelOffer {
            file: model_file.clone(),
            dims: None,
            thumb: None,
        }
        .card(None, now);
        crate::pulse_models::prepare_card(&config, &index, &model_file, &mut local).unwrap();
        locals.push(local);
    }
    drop(index);

    let mut fdm = card(
        Provider::Github,
        "Color dragon",
        "https://github.com/maker/models",
        "fdm",
    );
    fdm.pulse.print3d.as_mut().unwrap().features = view::features("Multicolor FDM dragon");
    let mut resin = card(
        Provider::Cults3d,
        "Resin miniature",
        "https://cults3d.com/en/3d-model/art/mini",
        "resin",
    );
    {
        let info = resin.pulse.print3d.as_mut().unwrap();
        info.price = p3::Price::Paid;
        info.features = view::features("Pre-supported resin miniature");
    }
    let plain = nyx_core::update_feed::digest_card("news:1", "Daily news", "Some news", now);
    let plain_id = plain.id.clone();
    let all: Vec<UpdateCard> = locals
        .iter()
        .cloned()
        .chain([fdm.clone(), resin.clone(), plain])
        .collect();
    for c in all {
        assert!(crate::pulse::add_post(&config, c).unwrap());
    }
    let page = crate::pulse::peek(&config, now).unwrap();
    let get = |id: &str| page.feed.iter().find(|p| p.id == id).unwrap();

    let f = get(&fdm.id).print3d.as_ref().unwrap();
    assert_eq!(f.price, "free");
    assert_eq!(f.explanation, "Because you have dragon");
    assert_eq!(
        f.printers[0].label,
        "K2 Plus FDM / 350³ / CFS multicolor / size unknown"
    );
    assert_eq!(f.handoff, view::Handoff::Auto);
    assert_eq!(
        f.search_chips
            .iter()
            .map(|c| c.label.as_str())
            .collect::<Vec<_>>(),
        [
            "MakerWorld",
            "Printables",
            "Thangs",
            "Creality Cloud",
            "MakerOnline"
        ]
    );
    let r = get(&resin.id).print3d.as_ref().unwrap();
    assert_eq!(r.price, "paid");
    assert_eq!(r.printers[0].label, "Halot resin / pre-supported");
    assert_eq!(r.handoff, view::Handoff::ChooseFile);
    assert!(get(&plain_id).print3d.is_none());

    let small = get(&locals[0].id).print3d.as_ref().unwrap();
    assert_eq!(small.price, "local");
    assert_eq!(
        small
            .printers
            .iter()
            .map(|p| (p.label.as_str(), p.fit))
            .collect::<Vec<_>>(),
        [
            ("K2 Plus FDM / 350³ / check OBJ units", "fits"),
            ("Halot resin / check OBJ units", "fits")
        ]
    );
    let large = get(&locals[1].id).print3d.as_ref().unwrap();
    assert_eq!(large.printers[0].fit, "too_large");

    let net = Fake::default();
    let unrelated = card(
        Provider::Cults3d,
        "Dragon",
        "https://cults3d.com/en/3d-model/art/other-dragon",
        "fdm",
    );
    assert_eq!(
        prepare(&config, &unrelated, &settings, &net).unwrap(),
        Prepared::ChooseFile
    );
    assert_eq!(
        prepare(&config, &locals[0], &settings, &net).unwrap(),
        Prepared::Model("dragon.obj".into())
    );
    assert_eq!(
        prepare(&config, &locals[0], &settings, &net).unwrap(),
        Prepared::Model("dragon.obj".into())
    );
    assert_eq!(
        std::fs::read(library(&config).join("dragon.obj")).unwrap(),
        OBJ
    );
    assert_eq!(std::fs::read_dir(library(&config)).unwrap().count(), 1);
    assert!(net.seen.borrow().is_empty());
}
