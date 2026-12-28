use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(unix)]
use std::time::Duration;

use super::uvtools::{
    build_convert_args, build_extract_layers_args, build_issues_args, build_properties_args,
    collect_extracted_layers, parse_issues_output, parse_properties_output,
    validate_uvtools_builds, IssueCheckOptions, ResinIssueKind, UvtoolsBinary, UvtoolsError,
    UVTOOLS, UVTOOLS_VERSION,
};
#[cfg(unix)]
use super::uvtools::{
    inspect_resin_file, run_convert, run_extract_layers, run_print_issues, run_print_properties,
};

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "nyx-uvtools-{label}-{}-{}-{}",
            std::process::id(),
            crate::now_ms(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn pinned_uvtools_builds_are_valid() {
    assert_eq!(UVTOOLS.name, "uvtools");
    assert_eq!(UVTOOLS.version, UVTOOLS_VERSION);
    assert_eq!(UVTOOLS_VERSION, "v7.2.4");
    validate_uvtools_builds().expect("all pinned UVtools URLs and SHA-256 hashes must be valid");
}

#[test]
fn arg_builders_validate_and_guard_dash_paths() {
    let props = build_properties_args(Path::new("-leading.ctb")).unwrap();
    assert_eq!(
        props,
        vec!["print-properties", "./-leading.ctb", "--no-progress"]
    );
    assert!(matches!(
        build_properties_args(Path::new("")),
        Err(UvtoolsError::InvalidRequest(_))
    ));

    let opts = IssueCheckOptions {
        islands: true,
        suction_cups: true,
        resin_traps: true,
        overhangs: true,
        group_islands: true,
    };
    let issues = build_issues_args(Path::new("model.ctb"), &opts).unwrap();
    assert_eq!(
        issues,
        vec![
            "print-issues",
            "model.ctb",
            "--islands",
            "--group-islands",
            "--suction-cups",
            "--resin-traps",
            "--overhangs",
            "--no-progress",
        ]
    );
    let none = IssueCheckOptions {
        islands: false,
        suction_cups: false,
        resin_traps: false,
        overhangs: false,
        group_islands: false,
    };
    assert!(matches!(
        build_issues_args(Path::new("model.ctb"), &none),
        Err(UvtoolsError::InvalidRequest(_))
    ));

    let extract = build_extract_layers_args(Path::new("-in.ctb"), Path::new("-out")).unwrap();
    assert_eq!(
        extract,
        vec![
            "extract",
            "./-in.ctb",
            "./-out",
            "--content",
            "Layers",
            "--no-progress",
        ]
    );

    let convert =
        build_convert_args(Path::new("a.ctb"), ".CXDLPv4", Path::new("b.cxdlpv4")).unwrap();
    assert_eq!(
        convert,
        vec!["convert", "a.ctb", "cxdlpv4", "b.cxdlpv4", "--no-progress",]
    );
    for bad in ["", "-", "a", "../ctb", "cxdlp;rm", "waytoolongformatname"] {
        assert!(
            matches!(
                build_convert_args(Path::new("a.ctb"), bad, Path::new("b.out")),
                Err(UvtoolsError::InvalidRequest(_))
            ),
            "expected invalid format error for {bad:?}"
        );
    }
}

#[test]
fn parses_properties_and_issues_outputs() {
    let props_text = "\
FileFormat: cxdlpv4
MachineName: Creality HALOT-MAGE S
LayerCount: 420
LayerHeight: 0.05 mm
BottomLayerCount: 5
ExposureTime: 2.5 s
BottomExposureTime: 30 s
Resolution: 13320x5120
PrintTime: 01:30:15
MaterialVolume: 48.25 mL
";
    let props = parse_properties_output(props_text);
    assert_eq!(props.format.as_deref(), Some("cxdlpv4"));
    assert_eq!(props.machine_name.as_deref(), Some("Creality HALOT-MAGE S"));
    assert_eq!(props.layer_count, Some(420));
    assert_eq!(props.layer_height_mm, Some(0.05));
    assert_eq!(props.bottom_layer_count, Some(5));
    assert_eq!(props.exposure_time_s, Some(2.5));
    assert_eq!(props.bottom_exposure_time_s, Some(30.0));
    assert_eq!(props.resolution_x, Some(13320));
    assert_eq!(props.resolution_y, Some(5120));
    assert_eq!(props.print_time_s, Some(5415));
    assert_eq!(props.resin_volume_ml, Some(48.25));
    assert!(props.raw_properties.contains_key("LayerCount"));

    let issues_text = "\
Islands: 2
Suction cups: 1
Resin traps: 1
Overhangs: 0
Layer 42: Island detected (120 px)
Layer 108: Island detected (45 px)
[SuctionCup] Layer 75: Closed cup area 12 mm2
Layer 108: Resin trap pocket
";
    let report = parse_issues_output(issues_text);
    assert_eq!(report.islands, 2);
    assert_eq!(report.suction_cups, 1);
    assert_eq!(report.resin_traps, 1);
    assert_eq!(report.overhangs, 0);
    assert_eq!(report.total_issues, 4);
    assert_eq!(report.layers_with_issues, vec![42, 75, 108]);
    assert_eq!(report.items.len(), 4);
    assert_eq!(report.items[0].kind, ResinIssueKind::Island);
    assert_eq!(report.items[0].layer, Some(42));
    assert_eq!(report.items[2].kind, ResinIssueKind::SuctionCup);
    assert_eq!(report.items[2].layer, Some(75));

    let clean = parse_issues_output("Islands: 0\nSuction cups: 0\nNo issues found.\n");
    assert_eq!(clean.total_issues, 0);
    assert!(clean.layers_with_issues.is_empty());
    assert!(clean.items.is_empty());
}

#[test]
fn detects_via_ui_cmd_from_binary_name() {
    assert!(!UvtoolsBinary::from_path(Path::new("UVtoolsCmd").to_path_buf()).via_ui_cmd);
    assert!(!UvtoolsBinary::from_path(Path::new("UVtoolsCmd.exe").to_path_buf()).via_ui_cmd);
    assert!(UvtoolsBinary::from_path(Path::new("UVtools").to_path_buf()).via_ui_cmd);
    assert!(UvtoolsBinary::from_path(Path::new("UVtools.exe").to_path_buf()).via_ui_cmd);
    assert!(
        UvtoolsBinary::from_path(Path::new("UVtools_linux-x64_v7.2.4.AppImage").to_path_buf())
            .via_ui_cmd
    );
}

#[test]
fn collects_extracted_layers_in_numeric_order() {
    let dir = TestDir::new("layers");
    let layers = dir.path().join("Layers");
    fs::create_dir_all(&layers).unwrap();
    for name in ["layer_10.png", "layer_2.png", "layer_1.png", "ignore.txt"] {
        fs::write(layers.join(name), b"png").unwrap();
    }
    let ordered = collect_extracted_layers(dir.path()).unwrap();
    let names: Vec<_> = ordered
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    assert_eq!(names, vec!["layer_1.png", "layer_2.png", "layer_10.png"]);
}

#[cfg(unix)]
fn write_fake_uvtools(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    let mut perms = fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).unwrap();
    path
}

#[cfg(unix)]
#[test]
fn runs_uvtools_subcommands_out_of_process() {
    let dir = TestDir::new("subcommands");
    let script = r#"#!/bin/sh
cmd="$1"
if [ "$cmd" = "--cmd" ]; then
  shift
  cmd="$1"
fi
case "$cmd" in
  print-properties)
    printf 'FileFormat: ctb\nLayerCount: 3\nLayerHeight: 0.05\nExposureTime: 2.2\nResolution: 4096x2560\nPrintTime: 1h 2m\n'
    ;;
  print-issues)
    printf 'Islands: 1\nSuction cups: 2\nResin traps: 0\nLayer 1: Island found\nLayer 2: Suction cup\nLayer 3: Suction cup\n'
    ;;
  extract)
    out="$3"
    mkdir -p "$out/Layers"
    printf 'PNG1' > "$out/Layers/layer_1.png"
    printf 'PNG2' > "$out/Layers/layer_2.png"
    printf 'PNG10' > "$out/Layers/layer_10.png"
    ;;
  convert)
    out="$4"
    printf 'CONVERTED:%s' "$3" > "$out"
    ;;
  *)
    printf 'unknown command: %s\n' "$cmd" >&2
    exit 2
    ;;
esac
"#;
    let bin = UvtoolsBinary::from_path(write_fake_uvtools(dir.path(), "UVtoolsCmd", script));
    let input = dir.path().join("sample.ctb");
    fs::write(&input, b"raw").unwrap();

    let props = run_print_properties(&bin, &input, Duration::from_secs(5), || false).unwrap();
    assert_eq!(props.layer_count, Some(3));
    assert_eq!(props.resolution_x, Some(4096));
    assert_eq!(props.print_time_s, Some(3720));

    let issues = run_print_issues(
        &bin,
        &input,
        &IssueCheckOptions::default(),
        Duration::from_secs(5),
        || false,
    )
    .unwrap();
    assert_eq!(issues.islands, 1);
    assert_eq!(issues.suction_cups, 2);
    assert_eq!(issues.layers_with_issues, vec![1, 2, 3]);

    let inspection = inspect_resin_file(
        &bin,
        &input,
        &IssueCheckOptions::default(),
        Duration::from_secs(5),
        || false,
    )
    .unwrap();
    assert_eq!(inspection.file_name, "sample.ctb");
    assert_eq!(inspection.format.as_deref(), Some("ctb"));

    let out_layers = dir.path().join("out_layers");
    let extracted =
        run_extract_layers(&bin, &input, &out_layers, Duration::from_secs(5), || false).unwrap();
    assert_eq!(extracted.layers.len(), 3);
    assert!(extracted.layers[0].ends_with("layer_1.png"));
    assert!(extracted.layers[2].ends_with("layer_10.png"));

    let converted_path = dir.path().join("sample.cxdlpv4");
    let converted = run_convert(
        &bin,
        &input,
        "cxdlpv4",
        &converted_path,
        Duration::from_secs(5),
        || false,
    )
    .unwrap();
    assert_eq!(converted.target_format, "cxdlpv4");
    assert_eq!(fs::read(&converted_path).unwrap(), b"CONVERTED:cxdlpv4");

    // Verify UI wrapper prepends `--cmd`.
    let ui_bin = UvtoolsBinary::from_path(write_fake_uvtools(dir.path(), "UVtools", script));
    assert!(ui_bin.via_ui_cmd);
    let ui_props = run_print_properties(&ui_bin, &input, Duration::from_secs(5), || false).unwrap();
    assert_eq!(ui_props.layer_count, Some(3));
}

#[cfg(unix)]
#[test]
fn reports_failure_and_cancellation() {
    let dir = TestDir::new("errors");
    let input = dir.path().join("bad.ctb");
    fs::write(&input, b"raw").unwrap();

    let fail_bin = UvtoolsBinary::from_path(write_fake_uvtools(
        dir.path(),
        "UVtoolsCmd",
        "#!/bin/sh\nprintf 'corrupt header\\n' >&2\nexit 1\n",
    ));
    let err =
        run_print_properties(&fail_bin, &input, Duration::from_secs(5), || false).unwrap_err();
    assert_eq!(
        err,
        UvtoolsError::Failed {
            detail: "corrupt header".into()
        }
    );

    let slow_bin = UvtoolsBinary::from_path(write_fake_uvtools(
        dir.path(),
        "UVtoolsCmd",
        "#!/bin/sh\nsleep 5\n",
    ));
    let cancelled =
        run_print_properties(&slow_bin, &input, Duration::from_secs(5), || true).unwrap_err();
    assert_eq!(cancelled, UvtoolsError::Cancelled);
}
