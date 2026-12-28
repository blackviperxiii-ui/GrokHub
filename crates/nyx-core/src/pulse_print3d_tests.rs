use super::*;
use crate::card_taste::{Reaction, Taste};
use crate::pulse_models::visual::{Purpose, VisualTags};
use crate::pulse_models::ModelIndex;
use serde_json::json;
use std::io::{Cursor, Write};
use std::path::PathBuf;

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "grokhub-print3d-{name}-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tags(subject: &str, style: &str, tech: PrintTechnology) -> VisualTags {
    VisualTags {
        subject: subject.into(),
        style: style.into(),
        purpose: Purpose::Decorative,
        print_technology: tech,
        tags: vec![],
    }
}

fn query(subject: &str, tech: PrintTechnology) -> Query {
    let traits = model_traits(
        &ModelProfile::default(),
        Some(&tags(subject, "low poly", tech)),
    );
    queries(&[traits], &PulseSignals::default()).remove(0)
}

fn keyed() -> Settings {
    Settings {
        thingiverse_token: "fake-thingiverse".into(),
        myminifactory_key: "fake-mmf".into(),
        cults3d_username: "user".into(),
        cults3d_api_key: "fake-cults".into(),
        ..Settings::default()
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn indexed_models_generate_traits_and_queries_that_follow_feedback() {
    let t = Temp::new("index");
    let downloads = t.0.join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let obj = b"v 0 0 0\nv 20 0 0\nv 20 10 0\nv 0 10 5\nf 1 2 3\nf 1 3 4\n";
    std::fs::write(downloads.join("a.obj"), obj).unwrap();

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("3D/3dmodel.model", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(
        br#"<model><metadata name="Title">Cable Clip</metadata><metadata name="Description">FDM organizer</metadata><resources><object id="1"><mesh><vertices><vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/></vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object></resources><build><item objectid="1"/></build></model>"#,
    )
    .unwrap();
    std::fs::write(downloads.join("b.3mf"), zip.finish().unwrap().into_inner()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(2100));

    let mut index = ModelIndex::open(&t.0.join(crate::pulse_models::DB_FILE)).unwrap();
    index.scan(Some(&downloads), &[]).unwrap();
    let models = index.models().unwrap();
    let dragon = models.iter().find(|m| m.format == "obj").unwrap();
    index.save_render(dragon, b"sheet", b"thumb", None).unwrap();
    index
        .tag_visual(dragon, &mut |_, _| {
            Ok(Some(tags(
                "Articulated Dragon",
                "Low-Poly",
                PrintTechnology::Fdm,
            )))
        })
        .unwrap();

    let local = local_models(&index).unwrap();
    assert_eq!(
        local,
        vec![
            strings(&[
                "print3d:subject:articulated dragon",
                "print3d:style:low poly",
                "print3d:tech:fdm"
            ]),
            strings(&["print3d:subject:cable clip", "print3d:tech:fdm"]),
        ]
    );

    let mut signals = PulseSignals::default();
    let initial = queries(&local, &signals);
    assert_eq!(
        initial
            .iter()
            .map(|q| q.subject.as_str())
            .collect::<Vec<_>>(),
        ["articulated dragon", "cable clip"]
    );

    let settings = Settings::load_with(&t.0, |_| None).unwrap();
    let mut sent = Vec::new();
    let (found, errors) = discover(&initial, &settings, true, 0, &signals, &mut |req| {
        sent.push((req.provider, req.url.clone(), req.headers.clone()));
        Ok(json!({"items": [{
            "name": "parametric-dragon",
            "html_url": "https://github.com/maker/parametric-dragon",
            "description": "A low poly articulated dragon",
            "owner": {"login": "maker"},
            "topics": ["openscad"]
        }]})
        .to_string())
    });
    assert!(errors.is_empty());
    assert_eq!(sent.len(), 3);
    for ((provider, url, headers), hub) in sent.iter().zip(["openscad", "cadquery", "gridfinity"]) {
        assert_eq!(*provider, Provider::Github);
        let parsed = url::Url::parse(url).unwrap();
        assert_eq!(parsed.host_str(), Some("api.github.com"));
        assert_eq!(parsed.path(), "/search/repositories");
        let q = parsed
            .query_pairs()
            .find(|(k, _)| k == "q")
            .unwrap()
            .1
            .into_owned();
        assert!(q.starts_with("articulated dragon "), "{q}");
        assert!(q.contains(&format!("topic:{hub}")), "{q}");
        assert!(!headers.iter().any(|(k, _)| k == "authorization"));
    }
    assert_eq!(found.len(), 1);
    let discovered = discovery_card(&found[0], 1000);
    assert_eq!(
        discovered.pulse.traits,
        strings(&[
            "print3d:subject:articulated dragon",
            "print3d:style:low poly",
            "print3d:tech:fdm"
        ])
    );
    assert_eq!(
        discovered.citations,
        ["https://github.com/maker/parametric-dragon"]
    );
    assert_eq!(
        discovered
            .pulse
            .print3d
            .as_ref()
            .unwrap()
            .search_chips
            .len(),
        5
    );

    let mut taste = Taste::default();
    taste.record(
        &discovered.id,
        crate::card_taste::card_traits(&discovered),
        Reaction::Dislike,
        1000,
    );
    let cable = crate::update_feed::digest_card("model-drop:b", "Cable clip", "", 1000);
    let mut cable = cable;
    assert!(apply_traits(&mut cable, &local[1]));
    taste.record(
        &cable.id,
        crate::card_taste::card_traits(&cable),
        Reaction::Like,
        1000,
    );
    signals.taste_weights = taste.weights_at(1000);
    signals.preferences = taste.preferences_at(1000);
    let learned = queries(&local, &signals);
    assert_eq!(learned[0].subject, "cable clip");
    assert!(learned
        .iter()
        .all(|q| q.subject != "articulated dragon" || q.score < initial[0].score));

    signals.muted_topics = crate::pulse::preference_words(&cable);
    assert_eq!(signals.muted_topics, ["cable clip"]);
    assert!(!signals.allows_card(&cable));
    assert!(queries(&local, &signals)
        .iter()
        .all(|q| q.subject != "cable clip"));

    std::fs::remove_file(downloads.join("a.obj")).unwrap();
    assert_eq!(local_models(&index).unwrap(), vec![local[1].clone()]);
}

#[test]
fn optional_sources_fail_cleanly_without_credentials() {
    let t = Temp::new("keys");
    let settings = Settings::load_with(&t.0, |_| None).unwrap();
    assert!(!settings.include_paid);
    let q = query("dragon", PrintTechnology::Fdm);
    for provider in [
        Provider::Thingiverse,
        Provider::MyMiniFactory,
        Provider::Cults3d,
    ] {
        let err = fetch(provider, &settings, &q, "", &mut |_| {
            panic!("unconfigured source sent a request")
        })
        .unwrap_err();
        assert_eq!(err, format!("{} is not configured", provider.label()));
    }
    let partial = Settings {
        cults3d_username: "user".into(),
        ..Settings::default()
    };
    assert!(request(Provider::Cults3d, &partial, "dragon", "").is_err());

    let env = Settings::load_with(&t.0, |name| {
        (name == "THINGIVERSE_TOKEN").then(|| "fake-env".to_string())
    })
    .unwrap();
    assert!(Provider::Thingiverse.configured(&env));
    assert!(!format!("{env:?}").contains("fake-env"));

    std::fs::write(t.0.join(CONFIG_FILE), "{broken").unwrap();
    assert!(Settings::load_with(&t.0, |_| None).is_err());
}

#[test]
fn keyed_sources_use_official_apis_and_filter_paid_models() {
    let mut settings = keyed();
    let q = query("dragon", PrintTechnology::Fdm);
    let mut requests = Vec::new();
    let thingiverse = fetch(Provider::Thingiverse, &settings, &q, "", &mut |r| {
        requests.push(r.clone());
        Ok(json!({"hits": [
            {"name": "Dragon", "public_url": "https://www.thingiverse.com/thing:1",
             "thumbnail": "https://cdn.thingiverse.com/a.jpg",
             "creator": {"name": "maker"}, "tags": [{"name": "low poly"}]},
            {"name": "Paid dragon", "public_url": "https://www.thingiverse.com/thing:2",
             "creator": {"name": "maker"}, "is_paid": true}
        ]})
        .to_string())
    })
    .unwrap();
    assert_eq!(
        requests[0].url,
        "https://api.thingiverse.com/search/dragon?type=things&sort=relevant&per_page=10"
    );
    assert!(requests[0]
        .headers
        .contains(&("authorization".into(), "Bearer fake-thingiverse".into())));
    assert_eq!(thingiverse.len(), 1);
    assert_eq!(thingiverse[0].title, "Dragon");
    assert_eq!(
        thingiverse[0].traits,
        strings(&[
            "print3d:subject:dragon",
            "print3d:style:low poly",
            "print3d:tech:fdm"
        ])
    );

    let mmf = json!({"items": [
        {"name": "Free miniature", "url": "https://www.myminifactory.com/object/1",
         "designer": {"username": "sculptor"},
         "images": [{"is_primary": true, "thumbnail": {"url": "https://cdn.myminifactory.com/1.png"}}],
         "licenses": [{"type": "store", "value": false}]},
        {"name": "Store miniature", "url": "https://www.myminifactory.com/object/2",
         "designer": {"username": "sculptor"},
         "licenses": [{"type": "store", "value": true}]},
        {"name": "Unknown miniature", "url": "https://www.myminifactory.com/object/3",
         "designer": {"username": "sculptor"}}
    ]})
    .to_string();
    let cults = json!({"data": {"creationsSearchBatch": {"results": [
        {"name": "Free vase", "url": "https://cults3d.com/en/3d-model/home/free-vase",
         "creator": {"nick": "potter"}, "price": null},
        {"name": "Paid vase", "url": "https://cults3d.com/en/3d-model/home/paid-vase",
         "creator": {"nick": "potter"}, "price": {"cents": 450}},
        {"name": "Unknown vase", "url": "https://cults3d.com/en/3d-model/home/unknown-vase",
         "creator": {"nick": "potter"}}
    ]}}})
    .to_string();

    let titles = |v: Vec<Discovery>| v.into_iter().map(|d| d.title).collect::<Vec<_>>();
    assert_eq!(
        titles(parse(Provider::MyMiniFactory, &mmf, &q, &settings).unwrap()),
        ["Free miniature"]
    );
    assert_eq!(
        titles(parse(Provider::Cults3d, &cults, &q, &settings).unwrap()),
        ["Free vase"]
    );

    let t = Temp::new("paid");
    std::fs::write(t.0.join(CONFIG_FILE), r#"{"include_paid":true}"#).unwrap();
    settings.include_paid = Settings::load_with(&t.0, |_| None).unwrap().include_paid;
    let all = parse(Provider::MyMiniFactory, &mmf, &q, &settings).unwrap();
    assert_eq!(
        all.iter().map(|d| d.price).collect::<Vec<_>>(),
        [Price::Free, Price::Paid, Price::Unknown]
    );
    assert_eq!(value_of(&all[0].traits, "tech"), Some("resin"));
    assert_eq!(
        parse(Provider::Cults3d, &cults, &q, &settings)
            .unwrap()
            .len(),
        3
    );

    let mmf_req = request(Provider::MyMiniFactory, &settings, "dragon", "").unwrap();
    assert_eq!(
        mmf_req.url,
        "https://www.myminifactory.com/api/v2/search?q=dragon&per_page=10&key=fake-mmf"
    );
    let cults_req = request(Provider::Cults3d, &settings, "dragon", "").unwrap();
    assert_eq!(cults_req.url, "https://cults3d.com/graphql");
    assert!(cults_req
        .headers
        .contains(&("authorization".into(), "Basic dXNlcjpmYWtlLWN1bHRz".into())));
    assert!(cults_req.body.unwrap()["query"]
        .as_str()
        .unwrap()
        .contains("creationsSearchBatch(query: \"dragon\""));
    assert!(parse(
        Provider::Cults3d,
        r#"{"errors":[{"message":"denied"}]}"#,
        &q,
        &settings
    )
    .is_err());
}

#[test]
fn one_failing_provider_does_not_stop_other_sources() {
    let settings = keyed();
    let qs = vec![query("dragon", PrintTechnology::Resin)];
    let mut called = Vec::new();
    let (found, errors) = discover(
        &qs,
        &settings,
        true,
        0,
        &PulseSignals::default(),
        &mut |r| {
            called.push(r.provider);
            match r.provider {
                Provider::Github => Err("HTTP 403".into()),
                Provider::MyMiniFactory => Ok(json!({"items": [{
                    "name": "Dragon", "url": "https://www.myminifactory.com/object/1",
                    "licenses": [{"type": "store", "value": false}]
                }]})
                .to_string()),
                Provider::Cults3d => {
                    Ok(json!({"data": {"creationsSearchBatch": {"results": []}}}).to_string())
                }
                Provider::Thingiverse => panic!("Thingiverse is for FDM"),
            }
        },
    );
    assert_eq!(
        called,
        [Provider::Github, Provider::MyMiniFactory, Provider::Cults3d]
    );
    assert_eq!(errors, ["GitHub: HTTP 403"]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "Dragon");
}

fn discovery(title: &str, creator: &str, url: &str, dhash: Option<u64>) -> Discovery {
    Discovery {
        provider: Provider::Thingiverse,
        title: title.into(),
        creator: creator.into(),
        url: url.into(),
        description: String::new(),
        thumbnail: None,
        price: Price::Free,
        traits: strings(&["print3d:subject:dragon"]),
        dhash,
        subject: "dragon".into(),
        score: 0.0,
        features: Vec::new(),
    }
}

#[test]
fn cross_posts_are_deduplicated_by_title_creator_and_thumbnail() {
    let descending = [[200, 180, 160, 140, 120, 100, 80, 60, 40]; 8];
    let ascending = [[40, 60, 80, 100, 120, 140, 160, 180, 200]; 8];
    assert_eq!(dhash(&descending), Some(u64::MAX));
    assert_eq!(dhash(&ascending), Some(0));
    assert_eq!(dhash(&[[255; 9]; 8]), None);

    let first = discovery(
        "Articulated Dragon!",
        "Maker",
        "https://www.thingiverse.com/thing:1",
        Some(0x0f0f_0f0f_0f0f_0f0f),
    );
    let same_name = discovery(
        "articulated-dragon",
        "MAKER",
        "https://cults3d.com/en/3d-model/art/dragon",
        None,
    );
    let same_image = discovery(
        "Flexi lizard",
        "Another maker",
        "https://www.myminifactory.com/object/2",
        Some(0x0f0f_0f0f_0f0f_0f0e),
    );
    let different = discovery(
        "Articulated dragon",
        "Someone else",
        "https://www.thingiverse.com/thing:3",
        Some(0xf0f0_f0f0_f0f0_f0f0),
    );
    let kept = dedupe(
        vec![
            first.clone(),
            same_name,
            same_image.clone(),
            different.clone(),
        ],
        &[],
    );
    assert_eq!(kept, vec![first.clone(), different.clone()]);

    let t = Temp::new("seen");
    let mut state = State::default();
    state.remember(Fingerprint::of(&first));
    state.save(&t.0).unwrap();
    let loaded = State::load(&t.0);
    assert_eq!(
        dedupe(vec![same_image.clone(), different.clone()], &loaded.seen),
        vec![different.clone()]
    );
    let saved = discovery_card(&first, 1000);
    let json = serde_json::to_string(&saved).unwrap();
    let restored: UpdateCard = serde_json::from_str(&json).unwrap();
    assert_eq!(
        dedupe(vec![same_image], &card_fingerprints(&[restored])),
        vec![]
    );
}

#[test]
fn outbound_search_chips_link_to_sites_that_are_never_fetched() {
    let traits = strings(&[
        "print3d:subject:articulated dragon",
        "print3d:style:low poly",
    ]);
    let chips: Vec<(String, String)> = search_chips(&traits)
        .into_iter()
        .map(|c| (c.label, c.url))
        .collect();
    let expected = [
        (
            "MakerWorld",
            "https://makerworld.com/en/search/models?keyword=articulated%20dragon",
        ),
        (
            "Printables",
            "https://www.printables.com/search/models?q=articulated%20dragon",
        ),
        (
            "Thangs",
            "https://thangs.com/search/articulated%20dragon?scope=all",
        ),
        (
            "Creality Cloud",
            "https://www.crealitycloud.com/search/models?q=articulated%20dragon&search_type=2&search_source=1",
        ),
        (
            "MakerOnline",
            "https://www.makeronline.com/en/search/modelList?keyword=articulated%20dragon",
        ),
    ];
    assert_eq!(
        chips,
        expected
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect::<Vec<_>>()
    );
    assert!(search_chips(&strings(&["print3d:tech:fdm"])).is_empty());
    assert!(!outbound_only("https://makerworld.com.example.org/a"));

    let body = json!({"hits": [
        {"name": "Cross post", "public_url": "https://www.printables.com/model/1"},
        {"name": "Official", "public_url": "https://www.thingiverse.com/thing:4",
         "thumbnail": "https://media.printables.com/a.png"}
    ]})
    .to_string();
    let parsed = parse(
        Provider::Thingiverse,
        &body,
        &query("dragon", PrintTechnology::Fdm),
        &Settings::default(),
    )
    .unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].title, "Official");
    assert_eq!(parsed[0].thumbnail, None);
}
