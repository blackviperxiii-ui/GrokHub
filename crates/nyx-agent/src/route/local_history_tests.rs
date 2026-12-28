use super::*;
use crate::route::local_bench::{BenchReport, EvalItemResult, EvalReport};

fn chat(tps: f64) -> Run {
    Run {
        ts_ms: 1_000,
        backend: Some("Vulkan".into()),
        ..Run::chat(tps, Some(300.0), Some(420))
    }
}

#[test]
fn each_model_keeps_its_latest_runs_per_source() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let bench = BenchReport {
        tokens_per_sec: 25.0,
        first_token_ms: 300,
        load_ms: 900,
        ram_peak_mb: 0,
        vram_peak_mb: 0,
        completion_tokens: 2,
        backend: "llama-server".into(),
    };
    let eval = EvalReport {
        items: vec![EvalItemResult {
            name: "search",
            pass: true,
            detail: String::new(),
        }],
    };
    record(dir, "alpha", Run::speed_test(&bench, &eval)).unwrap();
    for i in 0..(PER_SOURCE + 3) {
        record(dir, "alpha", chat(10.0 + i as f64)).unwrap();
    }
    record(dir, "bravo", chat(50.0)).unwrap();
    record(dir, "bravo", chat(f64::NAN)).unwrap();

    let history = load(dir);
    let names: Vec<&str> = history.models.iter().map(|m| m.model.as_str()).collect();
    assert_eq!(names, ["bravo", "alpha"]);
    assert_eq!(history.models[0].runs.len(), 1);
    let alpha = &history.models[1].runs;
    assert_eq!(alpha.len(), PER_SOURCE + 1);
    assert_eq!(alpha[0].source, Source::SpeedTest);
    assert_eq!(alpha[0].load_ms, Some(900));
    assert_eq!(alpha[0].eval_pass_rate, Some(1.0));
    assert_eq!(alpha[1].decode_tps, 13.0);
    assert_eq!(alpha[PER_SOURCE].decode_tps, 32.0);
}

#[test]
fn csv_lists_cached_benches_and_runs_and_defuses_formulas() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    assert_eq!(csv(dir), Err(NOTHING_TO_EXPORT.to_string()));
    assert!(!load(dir).exportable);

    let mut cache = BenchCache::new();
    let machine = format!("exact-engine-v1:100:200|cpu:0:8192:ssd{LOADED_BACKEND_SCOPE}CPU");
    cache.insert_measured(&machine, "my-model", Some(12_345), 18.5, Some(120.0));
    cache.save(dir).unwrap();
    assert!(load(dir).exportable);

    record(dir, "=SUM(A1)", chat(41.25)).unwrap();
    record(dir, "a,b", chat(9.0)).unwrap();

    let text = csv(dir).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        [
            HEADER,
            "first_load,,my-model,CPU,12345,cpu:0:8192:ssd,18.50,120.00,,,",
            "chat,1000,'=SUM(A1),Vulkan,,,41.25,300.00,420,,",
            "chat,1000,\"a,b\",Vulkan,,,9.00,300.00,420,,",
        ]
    );
}

#[test]
fn quiet_lasts_only_while_held_and_names_fall_back_to_the_file() {
    assert!(!quiet());
    let held = Quiet::hold();
    drop(Quiet::hold());
    assert!(quiet());
    drop(held);
    assert!(!quiet());
    assert_eq!(model_name(Path::new("my-app-model.gguf")), "my-app-model");
}
