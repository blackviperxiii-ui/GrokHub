use super::*;
use crate::route::local_doctor::{DoctorDetails, Report, Verdict};

const HOME: &str = "/home/fixture-person";
const KEY: &str = "sk-abcdefghijklmnopqrstuv";

fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let files = root.path().join("files");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("folders.json"),
        json!({ "files_root": files.to_string_lossy() }).to_string(),
    )
    .unwrap();
    (root, config, files)
}

#[test]
fn the_bundle_holds_launch_doctor_log_and_versions_without_secrets() {
    let (_root, config, _) = dirs();
    let engine = rd::server_path(&config);
    std::fs::create_dir_all(engine.parent().unwrap()).unwrap();
    let preset = config.join("preset.ini");
    std::fs::write(
        &preset,
        format!("[chat]\nctx-size = 4096\nhf-token = plainsecretvalue\nmodel = {HOME}/m.gguf\n"),
    )
    .unwrap();
    std::fs::write(
        engine.with_file_name("llama-server.log"),
        format!("loading {HOME}/m.gguf\nkey {KEY}\nrequest from opaque-session-77\n"),
    )
    .unwrap();

    let mut cmd = nyx_core::proc_util::command(&engine);
    cmd.args(["-c", "8192", "--api-key", "argvsecretvalue"])
        .args(["-hft", "hfsecretvalue", "--token=inlinesecret"])
        .arg("--models-preset")
        .arg(&preset)
        .env("LLAMA_API_KEY", "opaque-session-77")
        .env("GGML_VK_ALLOW_SYSMEM_FALLBACK", "1")
        .env_remove("HSA_OVERRIDE_GFX_VERSION");
    let ambient = [
        ("CUDA_VISIBLE_DEVICES", "0"),
        ("AWS_SECRET_ACCESS_KEY", "ambientsecretvalue"),
        ("SSH_AUTH_SOCK", "auth-sock"),
    ]
    .map(|(k, v)| (k.to_string(), v.to_string()));
    save_launch(&config, &launch_of(&cmd, ambient, Some(HOME)));
    let stored = std::fs::read_to_string(launch_path(&config)).unwrap();

    let report = Report {
        verdict: Verdict::StartFailed(format!("{HOME}/m.gguf is damaged")),
        facts: vec![format!("Engine: {HOME}/bin/llama-server.")],
        details: DoctorDetails {
            installed_variant: Some("vulkan".into()),
            ..DoctorDetails::default()
        },
    };
    let files: BTreeMap<&str, String> = bundle(Inputs {
        config_dir: &config,
        app_version: "9.8.7",
        report: &report,
        engines: vec![engine],
        token: Some("opaque-session-77".into()),
        home: Some(HOME.into()),
        ambient: BTreeMap::new(),
    })
    .into_iter()
    .collect();

    let argv: Vec<String> = serde_json::from_str(&files["argv.json"]).unwrap();
    assert_eq!(
        argv[1..8],
        [
            "-c",
            "8192",
            "--api-key",
            HIDDEN,
            "-hft",
            HIDDEN,
            "--token=[redacted]"
        ]
    );
    assert_eq!(
        files["env.txt"],
        "CUDA_VISIBLE_DEVICES=0\nGGML_VK_ALLOW_SYSMEM_FALLBACK=1\nHSA_OVERRIDE_GFX_VERSION=(removed)\nLLAMA_API_KEY=[redacted]\n"
    );
    assert!(files["doctor.txt"].contains("Engine: /home/user/bin/llama-server."));
    let doctor: Value = serde_json::from_str(&files["doctor.json"]).unwrap();
    assert_eq!(doctor["details"]["installedVariant"], "vulkan");
    assert!(files["llama-server.log"].contains("request from [redacted]"));
    assert!(files["llama-models-preset.ini"].contains("hf-token = [redacted]"));
    let versions: Value = serde_json::from_str(&files["versions.json"]).unwrap();
    assert_eq!(versions["app"], "9.8.7");
    assert_eq!(versions["os"], std::env::consts::OS);

    let all = stored + &files.values().cloned().collect::<String>();
    for secret in [
        KEY,
        HOME,
        "plainsecretvalue",
        "argvsecretvalue",
        "hfsecretvalue",
        "inlinesecret",
        "opaque-session-77",
        "ambientsecretvalue",
        "auth-sock",
    ] {
        assert!(!all.contains(secret), "{secret} leaked");
    }
}

#[test]
fn exports_land_beside_diagnostics_and_never_overwrite() {
    let (_root, config, files) = dirs();
    assert_eq!(
        export_csv(&config),
        Err(crate::route::local_history::NOTHING_TO_EXPORT.to_string())
    );

    let first = export_zip(&config, "1.0.0").unwrap();
    let second = export_zip(&config, "1.0.0").unwrap();
    assert_ne!(first, second);
    assert!(first.starts_with(&files));
    assert!(std::fs::read(&first).unwrap().starts_with(b"PK"));

    let run = crate::route::local_history::Run::chat(22.0, None, Some(150));
    crate::route::local_history::record(&config, "my-model", run).unwrap();
    let csv = export_csv(&config).unwrap();
    assert_eq!(csv.extension().unwrap(), "csv");
    let body = std::fs::read_to_string(csv).unwrap();
    assert_eq!(body.lines().count(), 2);
    assert!(body.contains(",my-model,"));
}
