//! The product's name, tagline, companion name and About link label, read from
//! `brand/brand.json` at the repo root. The cabin, the shell and the web UI
//! (`ui/src/brand.ts`) all read that one file, so a rename is one line there.

use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Folder, keychain and app-id name.
pub const INTERNAL_ID: &str = NEW_INTERNAL_ID;
/// Target folder, keychain and app-id name for the Nyx Agent internal rename.
pub const NEW_INTERNAL_ID: &str = "NyxAgent";
/// Legacy folder, keychain and app-id name preserved for migration reads.
pub const LEGACY_INTERNAL_ID: &str = "GrokHub";

/// Default unbound workspace directory name under the user's home folder.
pub const WORK_DIR_NAME: &str = "NyxAgent-Work";
/// Legacy default workspace directory name preserved for migration and display.
pub const LEGACY_WORK_DIR_NAME: &str = "GrokHub-Work";

/// Target Tauri bundle identifier.
pub const NEW_BUNDLE_ID: &str = "dev.nyxagent.shell";
/// Legacy Tauri bundle identifier.
pub const LEGACY_BUNDLE_ID: &str = "dev.grokhub.shell";

/// Provider-keys keychain service name.
pub const KEY_SERVICE_PROVIDERS: &str = NEW_KEY_SERVICE_PROVIDERS;
/// Target provider-keys keychain service name.
pub const NEW_KEY_SERVICE_PROVIDERS: &str = "NyxAgent provider keys";
/// Legacy provider-keys keychain service name preserved for migration reads.
pub const LEGACY_KEY_SERVICE_PROVIDERS: &str = "GrokHub provider keys";

/// Product names the app shipped under before, newest first. Folders named
/// after the product (the user files folder) keep an existing older one.
/// The Start at login entry's name (`~/.config/autostart/Nyx Agent.desktop`,
/// the `Nyx Agent` value under Windows' Run key, the macOS launch agent).
pub const AUTOSTART_NAME: &str = NEW_AUTOSTART_NAME;
/// Target Start at login entry name for the Nyx Agent internal rename.
pub const NEW_AUTOSTART_NAME: &str = "Nyx Agent";
/// Legacy Start at login entry name removed during autostart migration.
pub const LEGACY_AUTOSTART_NAME: &str = "Loadout";

pub const LEGACY_PRODUCT_NAMES: &[&str] = &["Loadout", "GrokHub"];

/// Read `new_name` from the environment first; if unset or blank, fall back to
/// `legacy_name` so existing `GROKHUB_*` / `LOADOUT_*` env vars keep working.
pub fn env_var_compat(new_name: &str, legacy_name: &str) -> Option<String> {
    let pick = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    pick(new_name).or_else(|| pick(legacy_name))
}

/// `OsString` variant of [`env_var_compat`].
pub fn env_var_os_compat(new_name: &str, legacy_name: &str) -> Option<std::ffi::OsString> {
    let pick =
        |name: &str| std::env::var_os(name).filter(|v| !v.to_string_lossy().trim().is_empty());
    pick(new_name).or_else(|| pick(legacy_name))
}

const BRAND_JSON: &str = include_str!("../../../brand/brand.json");

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Brand {
    pub product_name: String,
    pub tagline: String,
    pub companion_name: String,
    pub support_label: String,
}

fn parse(raw: &str) -> Option<Brand> {
    let brand: Brand = serde_json::from_str(raw).ok()?;
    let filled = [
        &brand.product_name,
        &brand.tagline,
        &brand.companion_name,
        &brand.support_label,
    ]
    .iter()
    .all(|s| !s.trim().is_empty());
    filled.then_some(brand)
}

static BRAND: LazyLock<Brand> = LazyLock::new(|| {
    // A broken brand.json fails `brand_json_parses` in CI; this only keeps a
    // hand-edited build from showing blanks.
    parse(BRAND_JSON).unwrap_or_else(|| Brand {
        product_name: INTERNAL_ID.to_string(),
        tagline: String::new(),
        companion_name: String::new(),
        support_label: "Support the developer".to_string(),
    })
});

/// The name people see: window titles, tray, About, welcome, notifications.
pub fn product_name() -> &'static str {
    &BRAND.product_name
}

pub fn tagline() -> &'static str {
    &BRAND.tagline
}

/// The companion's name, shown wherever the companion speaks or is shown.
pub fn companion_name() -> &'static str {
    &BRAND.companion_name
}

/// The quiet link in Settings → About, shown only once a support URL is set.
pub fn support_label() -> &'static str {
    &BRAND.support_label
}

/// `template` with each `{product}` replaced by the product name, for copy
/// that has to stay `&'static str` (consts and static tables). Each template
/// is filled once and kept for the life of the process.
pub fn filled(template: &'static str) -> &'static str {
    static FILLED: LazyLock<Mutex<HashMap<&'static str, &'static str>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    if !template.contains("{product}") {
        return template;
    }
    let mut map = FILLED.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(template).or_insert_with(|| {
        Box::leak(
            template
                .replace("{product}", product_name())
                .into_boxed_str(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_json_parses() {
        assert_eq!(
            parse(BRAND_JSON),
            Some(Brand {
                product_name: "Nyx Agent".into(),
                tagline: "Gear up. Level up.".into(),
                companion_name: "Nyx".into(),
                support_label: "Support the developer".into(),
            })
        );
        assert_eq!(product_name(), "Nyx Agent");
        assert_eq!(tagline(), "Gear up. Level up.");
        assert_eq!(companion_name(), "Nyx");
        assert_eq!(support_label(), "Support the developer");
    }

    #[test]
    fn rename_is_one_field() {
        let renamed = BRAND_JSON.replace("\"Nyx Agent\"", "\"Namehere\"");
        assert_eq!(
            parse(&renamed).map(|b| b.product_name),
            Some("Namehere".into())
        );
    }

    #[test]
    fn blank_or_broken_brand_is_refused() {
        assert_eq!(parse("{}"), None);
        assert_eq!(parse("not json"), None);
        assert_eq!(
            parse(r#"{"productName":" ","tagline":"t","companionName":"c","supportLabel":"s"}"#),
            None
        );
        assert_eq!(
            parse(r#"{"productName":"p","tagline":"t","companionName":"c","supportLabel":""}"#),
            None
        );
    }

    #[test]
    fn filled_names_the_product_and_reuses_one_copy() {
        let a = filled("Open {product} again, {product}.");
        assert_eq!(a, "Open Nyx Agent again, Nyx Agent.");
        assert!(std::ptr::eq(a, filled("Open {product} again, {product}.")));
        assert_eq!(filled("No name here."), "No name here.");
    }

    #[test]
    fn internal_id_stays_put() {
        assert_eq!(INTERNAL_ID, "NyxAgent");
        assert_eq!(NEW_INTERNAL_ID, "NyxAgent");
        assert_eq!(LEGACY_INTERNAL_ID, "GrokHub");
        assert_eq!(WORK_DIR_NAME, "NyxAgent-Work");
        assert_eq!(LEGACY_WORK_DIR_NAME, "GrokHub-Work");
        assert_eq!(NEW_BUNDLE_ID, "dev.nyxagent.shell");
        assert_eq!(LEGACY_BUNDLE_ID, "dev.grokhub.shell");
        assert_eq!(KEY_SERVICE_PROVIDERS, "NyxAgent provider keys");
        assert_eq!(NEW_KEY_SERVICE_PROVIDERS, "NyxAgent provider keys");
        assert_eq!(LEGACY_KEY_SERVICE_PROVIDERS, "GrokHub provider keys");
        assert_eq!(AUTOSTART_NAME, "Nyx Agent");
        assert_eq!(NEW_AUTOSTART_NAME, "Nyx Agent");
        assert_eq!(LEGACY_AUTOSTART_NAME, "Loadout");
        assert_eq!(LEGACY_PRODUCT_NAMES, &["Loadout", "GrokHub"]);
    }

    #[test]
    fn env_var_compat_prefers_new_name_and_falls_back_to_legacy() {
        let new_k = "NYX_TEST_COMPAT_ENV_A";
        let old_k = "GROKHUB_TEST_COMPAT_ENV_A";
        unsafe {
            std::env::remove_var(new_k);
            std::env::remove_var(old_k);
        }
        assert_eq!(env_var_compat(new_k, old_k), None);

        unsafe { std::env::set_var(old_k, "beta") };
        assert_eq!(env_var_compat(new_k, old_k).as_deref(), Some("beta"));

        unsafe { std::env::set_var(new_k, "stable") };
        assert_eq!(env_var_compat(new_k, old_k).as_deref(), Some("stable"));

        unsafe { std::env::set_var(new_k, "   ") };
        assert_eq!(env_var_compat(new_k, old_k).as_deref(), Some("beta"));

        unsafe {
            std::env::remove_var(new_k);
            std::env::remove_var(old_k);
        }
    }

    #[test]
    fn nyx_and_grokhub_channel_env_vars_resolve_identically() {
        unsafe {
            std::env::remove_var("NYX_CHANNEL");
            std::env::remove_var("GROKHUB_CHANNEL");
        }
        assert_eq!(env_var_compat("NYX_CHANNEL", "GROKHUB_CHANNEL"), None);
        unsafe { std::env::set_var("GROKHUB_CHANNEL", "beta") };
        assert_eq!(
            env_var_compat("NYX_CHANNEL", "GROKHUB_CHANNEL").as_deref(),
            Some("beta")
        );
        unsafe {
            std::env::remove_var("GROKHUB_CHANNEL");
            std::env::set_var("NYX_CHANNEL", "beta");
        }
        assert_eq!(
            env_var_compat("NYX_CHANNEL", "GROKHUB_CHANNEL").as_deref(),
            Some("beta")
        );
        unsafe {
            std::env::remove_var("NYX_CHANNEL");
            std::env::remove_var("GROKHUB_CHANNEL");
        }
    }
}
