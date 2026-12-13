//! The shell takes every visible product name from `brand/brand.json`
//! (`nyx_core::brand`), so a rename there reaches every string.

use std::path::Path;

/// Literals that may still say GrokHub, and why.
const ALLOWED: &[&str] = &["LEGACY_WIN_OLD_AUTOSTART_NAME"];

fn names_in_literals(src: &str, name: &str) -> Vec<String> {
    src.lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//"))
        .filter(|line| {
            line.split('"')
                .skip(1)
                .step_by(2)
                .any(|lit| lit.contains(name))
        })
        .filter(|line| !ALLOWED.iter().any(|ok| line.contains(ok)))
        .map(str::to_string)
        .collect()
}

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("src dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn shell_strings_take_the_name_from_brand_json() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut hits = Vec::new();
    // The shell's own sources (feature folders too) and the Code tab's shared
    // crate it shows.
    let mut files = Vec::new();
    for dir in [root.join("src"), root.join("../crates/nyx-code/src")] {
        rust_files(&dir, &mut files);
    }
    for path in files {
        let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        // Tests quote what the shell shows, and this file names what it bans.
        if !file.ends_with(".rs")
            || file.ends_with("_tests.rs")
            || file == "tests.rs"
            || file == "brand_guard.rs"
        {
            continue;
        }
        let src = std::fs::read_to_string(&path).expect("read");
        let shipped = src
            .find("#[cfg(test)]")
            .map_or(src.as_str(), |at| &src[..at]);
        for name in ["GrokHub", nyx_core::brand::product_name()] {
            for line in names_in_literals(shipped, name) {
                hits.push(format!("{file}: {line}"));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "hardcoded product name, use nyx_core::brand:\n{}",
        hits.join("\n")
    );
}

#[test]
fn guard_catches_a_hardcoded_name() {
    assert_eq!(
        names_in_literals(
            "let t = \"Show GrokHub\";\n// GrokHub in a comment\n",
            "GrokHub"
        ),
        vec!["let t = \"Show GrokHub\";".to_string()]
    );
    // The models folder label takes the brand now, so it is caught too.
    assert_eq!(
        names_in_literals("Source::Folder => \"GrokHub models\",", "GrokHub").len(),
        1
    );
}

#[test]
fn tray_and_errors_use_the_brand_name() {
    assert_eq!(
        crate::remote::refused(),
        "The web app can't do that. Use Nyx Agent on your computer."
    );
    assert_eq!(crate::credential::SERVICE, nyx_core::brand::INTERNAL_ID);
}

#[test]
fn tauri_conf_product_name_matches_brand() {
    let conf =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"))
            .expect("read tauri.conf.json");
    let v: serde_json::Value = serde_json::from_str(&conf).expect("parse tauri.conf.json");
    let product = v
        .get("productName")
        .and_then(|n| n.as_str())
        .expect("productName string");
    assert_eq!(product, nyx_core::brand::product_name());
}

#[test]
fn tauri_conf_bundle_id_is_nyxagent_while_config_dir_stays_nyxagent() {
    let conf =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tauri.conf.json"))
            .expect("read tauri.conf.json");
    let v: serde_json::Value = serde_json::from_str(&conf).expect("parse tauri.conf.json");
    let identifier = v
        .get("identifier")
        .and_then(|n| n.as_str())
        .expect("identifier string");
    assert_eq!(identifier, nyx_core::brand::NEW_BUNDLE_ID);
    assert_eq!(identifier, "dev.nyxagent.shell");
    let cfg = nyx_core::paths::default_config_dir();
    assert_eq!(
        cfg.file_name().and_then(|n| n.to_str()),
        Some(nyx_core::brand::INTERNAL_ID)
    );
}
