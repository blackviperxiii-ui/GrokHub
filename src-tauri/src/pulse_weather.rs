//! Shell Pulse Weather: settings, guarded fetches, and the Pulse tick.
//! Parsing and card rules live in `nyx_core::pulse_weather`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nyx_agent::harness as hx;
use nyx_core::http;
use nyx_core::pulse_weather::{self as wx, Place, Units, WeatherSettings, WeatherState};
use nyx_core::pulse_writer;
use serde::Serialize;

use crate::pulse;
use crate::pulse_feed;

const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const BODY_CAP: u64 = 2 * 1024 * 1024;

pub trait WeatherNet {
    fn get(&self, url: &str, user_agent: &str, accept: &str) -> Result<(u16, String), String>;
}

pub struct LiveWeatherNet {
    config_dir: PathBuf,
}

impl LiveWeatherNet {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            config_dir: config_dir.to_path_buf(),
        }
    }
}

impl WeatherNet for LiveWeatherNet {
    fn get(&self, url: &str, user_agent: &str, accept: &str) -> Result<(u16, String), String> {
        if !nyx_core::public_http_url(url) {
            return Err("not a public address".into());
        }
        hx::guard_quiet(&self.config_dir, &hx::EgressReq::new(url, &[]))?;
        let resp = http::agent(http::Opts {
            redirects: 0,
            overall: Some(FETCH_TIMEOUT),
            public_only: true,
            ..Default::default()
        })
        .get(url)
        .header("user-agent", user_agent)
        .header("accept", accept)
        .call()
        .map_err(|e| e.to_string())?;
        let status = resp.status();
        let mut buf = Vec::new();
        resp.into_reader()
            .take(BODY_CAP)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        Ok((status, String::from_utf8_lossy(&buf).into_owned()))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeatherView {
    pub enabled: bool,
    pub units: String,
    pub query: String,
    pub place: Option<Place>,
    pub note: String,
}

fn settings_path_note(settings: &WeatherSettings, state: &WeatherState) -> String {
    if !settings.enabled {
        return String::new();
    }
    if settings.place.is_some() {
        return String::new();
    }
    if !state.note.is_empty() {
        return state.note.clone();
    }
    wx::UNSET_NOTE.to_string()
}

pub fn load_settings_raw(config_dir: &Path) -> WeatherSettings {
    nyx_core::app_json::read(config_dir)
        .ok()
        .and_then(|map| map.get(wx::SETTINGS_KEY).cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

pub fn load_settings(config_dir: &Path) -> WeatherSettings {
    let mut settings = load_settings_raw(config_dir);
    if let Some(place) = crate::personal_locations::active_place(config_dir) {
        settings.place = Some(place);
    }
    settings
}

fn save_settings(config_dir: &Path, settings: &WeatherSettings) -> Result<(), String> {
    nyx_core::app_json::patch(
        config_dir,
        &[(
            wx::SETTINGS_KEY,
            serde_json::to_value(settings).map_err(|e| e.to_string())?,
        )],
    )
}

fn state_path(config_dir: &Path) -> PathBuf {
    config_dir.join(wx::STATE_FILE)
}

pub fn load_state(config_dir: &Path) -> WeatherState {
    std::fs::read_to_string(state_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_state(config_dir: &Path, state: &WeatherState) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    std::fs::write(state_path(config_dir), text).map_err(|e| e.to_string())
}

pub fn view(config_dir: &Path) -> WeatherView {
    let settings = load_settings(config_dir);
    let state = load_state(config_dir);
    WeatherView {
        enabled: settings.enabled,
        units: settings.units.as_str().to_string(),
        query: settings.query.clone(),
        place: settings.place.clone(),
        note: settings_path_note(&settings, &state),
    }
}

pub fn set_enabled(config_dir: &Path, enabled: bool) -> Result<WeatherView, String> {
    let mut settings = load_settings(config_dir);
    settings.enabled = enabled;
    save_settings(config_dir, &settings)?;
    Ok(view(config_dir))
}

pub fn set_units(config_dir: &Path, units: &str) -> Result<WeatherView, String> {
    let mut settings = load_settings(config_dir);
    settings.units = Units::parse(units);
    save_settings(config_dir, &settings)?;
    Ok(view(config_dir))
}

pub fn set_place(
    config_dir: &Path,
    query: &str,
    net: &dyn WeatherNet,
) -> Result<WeatherView, String> {
    let query = query.trim();
    if query.is_empty() {
        let mut settings = load_settings(config_dir);
        settings.place = None;
        settings.query.clear();
        save_settings(config_dir, &settings)?;
        let listed = crate::personal_locations::load(config_dir);
        if let Some(id) = listed.active_id.clone() {
            let _ = crate::personal_locations::remove(config_dir, &id);
        }
        let mut state = load_state(config_dir);
        state.locate_tried = false;
        state.note = wx::UNSET_NOTE.to_string();
        let _ = save_state(config_dir, &state);
        return Ok(view(config_dir));
    }
    let (status, body) = net.get(
        &wx::geocode_url(query),
        nyx_agent::USER_AGENT,
        "application/json",
    )?;
    if status != 200 {
        return Err(format!("Couldn't look up that place (HTTP {status})."));
    }
    let Some(place) = wx::parse_geocode(&body) else {
        return Err("No matching city or ZIP.".into());
    };
    let mut settings = load_settings_raw(config_dir);
    settings.query = query.to_string();
    settings.place = Some(place.clone());
    save_settings(config_dir, &settings)?;
    let _ = crate::personal_locations::adopt_place(config_dir, &place);
    let mut state = load_state(config_dir);
    state.note.clear();
    state.locate_tried = true;
    let _ = save_state(config_dir, &state);
    Ok(view(config_dir))
}

fn clock_offset(config_dir: &Path) -> Option<i32> {
    pulse_feed::state(config_dir)
        .utc_offset_min
        .or_else(crate::scheduler::utc_offset)
}

fn profile_text(config_dir: &Path) -> String {
    std::fs::read_to_string(config_dir.join("memory").join("USER.md")).unwrap_or_default()
}

fn resolve_place(
    config_dir: &Path,
    settings: &mut WeatherSettings,
    state: &mut WeatherState,
    net: &dyn WeatherNet,
) -> Option<Place> {
    if let Some(place) = crate::personal_locations::active_place(config_dir) {
        settings.place = Some(place.clone());
        return Some(place);
    }
    if let Some(place) = settings.place.clone() {
        let _ = crate::personal_locations::adopt_place(config_dir, &place);
        return Some(place);
    }
    if let Some(query) = wx::location_query_from_profile(&profile_text(config_dir)) {
        if let Ok((200, body)) = net.get(
            &wx::geocode_url(&query),
            nyx_agent::USER_AGENT,
            "application/json",
        ) {
            if let Some(place) = wx::parse_geocode(&body) {
                settings.place = Some(place.clone());
                settings.query = query;
                let _ = save_settings(config_dir, settings);
                let _ = crate::personal_locations::adopt_place(config_dir, &place);
                state.note.clear();
                return Some(place);
            }
        }
    }
    if !state.locate_tried {
        state.locate_tried = true;
        if let Ok((200, body)) = net.get(wx::IP_GEO, nyx_agent::USER_AGENT, "application/json") {
            if let Some(place) = wx::parse_ipwho(&body) {
                settings.place = Some(place.clone());
                if settings.query.is_empty() {
                    settings.query = place.label.clone();
                }
                if !place.in_us() {
                    settings.units = Units::Celsius;
                }
                let _ = save_settings(config_dir, settings);
                let _ = crate::personal_locations::adopt_place(config_dir, &place);
                state.note.clear();
                return Some(place);
            }
        }
    }
    state.note = wx::UNSET_NOTE.to_string();
    None
}

/// Weather runs on the Pulse clock even when the writer is waiting, quiet, or
/// has no model sign-in.
pub fn tick(config_dir: &Path, now_ms: u64, just_opened: bool, quiet: bool) {
    let net = LiveWeatherNet::new(config_dir);
    tick_with(config_dir, now_ms, just_opened, quiet, &net);
}

pub fn tick_with(
    config_dir: &Path,
    now_ms: u64,
    just_opened: bool,
    quiet: bool,
    net: &dyn WeatherNet,
) {
    let mut settings = load_settings(config_dir);
    if !settings.enabled {
        return;
    }
    let mut state = load_state(config_dir);
    let _ = pulse::edit_cards(config_dir, &mut |cards| wx::retire_expired(cards, now_ms));
    let Some(offset) = clock_offset(config_dir) else {
        return;
    };
    let Some(place) = resolve_place(config_dir, &mut settings, &mut state, net) else {
        let _ = save_state(config_dir, &state);
        return;
    };
    let units = settings.units;
    let (ymd, _, _) = wx::local_parts(now_ms, offset);
    if wx::forecast_due(now_ms, offset, state.last_forecast_ymd.as_deref()) {
        if let Ok((200, body)) = net.get(
            &wx::forecast_url(&place, units),
            nyx_agent::USER_AGENT,
            "application/json",
        ) {
            if let Some(forecast) = wx::parse_forecast(&body) {
                let card = wx::forecast_card(&forecast, &place, units, &ymd, now_ms);
                let _ = pulse::edit_cards(config_dir, &mut |cards| {
                    wx::upsert_forecast(cards, card.clone())
                });
                state.last_forecast_ymd = Some(ymd);
            }
        }
    }
    let writer = pulse_feed::state(config_dir);
    let every = u64::from(pulse_writer::cadence_mins(writer.last_engaged_ms, now_ms)) * 60 * 1000;
    if wx::alerts_due(state.last_alerts_ms, now_ms, every, just_opened) {
        if place.in_us() {
            match net.get(
                &wx::nws_url(&place),
                wx::NWS_USER_AGENT,
                "application/geo+json",
            ) {
                Ok((200, body)) => {
                    let alerts = wx::parse_alerts(&body);
                    let _ = pulse::edit_cards(config_dir, &mut |cards| {
                        wx::reconcile_alerts(cards, &alerts, now_ms, offset, quiet)
                    });
                }
                Ok((404, _)) | Ok((400, _)) => {}
                _ => {}
            }
        } else {
            let _ = pulse::edit_cards(config_dir, &mut |cards| {
                wx::reconcile_alerts(cards, &[], now_ms, offset, quiet)
            });
        }
        state.last_alerts_ms = now_ms;
    } else if !quiet {
        let _ = pulse::edit_cards(config_dir, &mut |cards| wx::release_quiet_holds(cards));
    }
    state.note.clear();
    let _ = save_state(config_dir, &state);
}

pub fn page_note(config_dir: &Path) -> String {
    let settings = load_settings(config_dir);
    let state = load_state(config_dir);
    settings_path_note(&settings, &state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct FakeNet {
        replies: Mutex<HashMap<String, (u16, String)>>,
    }

    impl FakeNet {
        fn new() -> Self {
            Self {
                replies: Mutex::new(HashMap::new()),
            }
        }

        fn put(&self, url: &str, status: u16, body: &str) {
            self.replies
                .lock()
                .unwrap()
                .insert(url.to_string(), (status, body.to_string()));
        }
    }

    impl WeatherNet for FakeNet {
        fn get(&self, url: &str, _ua: &str, _accept: &str) -> Result<(u16, String), String> {
            self.replies
                .lock()
                .unwrap()
                .get(url)
                .cloned()
                .ok_or_else(|| format!("no fake for {url}"))
        }
    }

    fn dirs(name: &str) -> (PathBuf, nyx_agent::perm::ConfigGuard) {
        let config = std::env::temp_dir().join(format!(
            "grokhub-shell-weather-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&config).expect("cfg");
        let guard = nyx_agent::perm::ConfigGuard::set(&config);
        std::fs::write(config.join("updates.json"), "[]").expect("updates");
        (config, guard)
    }

    const PLACE: &str = r#"{"results":[{"name":"River City","admin1":"Texas","country_code":"US","latitude":30.27,"longitude":-97.74}]}"#;
    const FORECAST: &str = r#"{"current":{"temperature_2m":61.4,"weather_code":2,"wind_speed_10m":8.2,"wind_gusts_10m":14.0},"daily":{"weather_code":[61],"temperature_2m_max":[68.2],"temperature_2m_min":[49.6],"precipitation_probability_max":[40],"wind_speed_10m_max":[12.4],"wind_gusts_10m_max":[22.1],"uv_index_max":[3.4],"sunrise":["2026-12-20T07:12"],"sunset":["2026-12-20T17:28"]}}"#;
    const ALERTS: &str = r#"{"features":[{"id":"https://api.weather.gov/alerts/urn:oid:1","properties":{"id":"urn:oid:1","event":"Tornado Warning","severity":"Extreme","headline":"Tornado Warning for Travis County","description":"A tornado was spotted.","expires":"2026-12-20T23:00:00-06:00"}}]}"#;

    #[test]
    fn tick_posts_forecast_from_five_and_warning_in_quiet_hours() {
        let (config, _guard) = dirs("tick");
        pulse_feed::with_state(&config, |s| {
            s.utc_offset_min = Some(-360);
        })
        .expect("clock");
        let settings = WeatherSettings {
            place: Some(Place {
                label: "River City, Texas".into(),
                lat: 30.27,
                lon: -97.74,
                country_code: "US".into(),
            }),
            ..WeatherSettings::default()
        };
        save_settings(&config, &settings).expect("settings");
        let net = FakeNet::new();
        let place = settings.place.clone().unwrap();
        net.put(&wx::forecast_url(&place, Units::Fahrenheit), 200, FORECAST);
        net.put(&wx::nws_url(&place), 200, ALERTS);

        let at_459 = 1_797_764_340_000;
        tick_with(&config, at_459, true, true, &net);
        let cards = crate::pulse::load(&config, None, at_459).expect("page");
        assert!(
            cards.feed.iter().all(|p| p.source != "Weather"),
            "forecast waits until 5:00 AM"
        );

        let at_5 = 1_797_764_400_000;
        tick_with(&config, at_5, false, true, &net);
        let page = crate::pulse::load(&config, None, at_5).expect("page");
        assert!(
            page.feed
                .iter()
                .any(|p| p.source == "Weather" && p.title.contains("68°F")),
            "early-AM forecast posts during quiet hours"
        );
        assert!(
            page.feed
                .iter()
                .any(|p| p.source == "NWS" && p.title.contains("Tornado Warning")),
            "warnings bypass quiet hours"
        );
        assert_eq!(page.feed[0].source, "NWS");

        tick_with(&config, at_5 + 60_000, false, true, &net);
        let again = crate::pulse::load(&config, None, at_5 + 60_000).expect("page");
        let forecasts = again.feed.iter().filter(|p| p.source == "Weather").count();
        assert_eq!(forecasts, 1, "once per morning");
    }

    #[test]
    fn unset_location_sets_the_one_line_note() {
        let (config, _guard) = dirs("unset");
        let view = view(&config);
        assert!(view.enabled);
        assert_eq!(view.note, wx::UNSET_NOTE);
        assert!(view.place.is_none());
    }

    #[test]
    fn geocode_saves_label_lat_lon_country() {
        let (config, _guard) = dirs("geo");
        let net = FakeNet::new();
        net.put(&wx::geocode_url("78701"), 200, PLACE);
        let view = set_place(&config, "78701", &net).expect("place");
        let place = view.place.expect("saved");
        assert_eq!(place.label, "River City, Texas");
        assert_eq!(place.country_code, "US");
        assert_eq!(place.lat, 30.27);
        assert_eq!(place.lon, -97.74);
        let listed = crate::personal_locations::view(&config);
        assert_eq!(listed.locations.len(), 1);
        assert_eq!(listed.locations[0].city, "River City");
    }

    #[test]
    fn pulse_weather_reads_migrated_personal_location() {
        let (config, _guard) = dirs("migrate-personal");
        save_settings(
            &config,
            &WeatherSettings {
                place: Some(Place {
                    label: "River City, Texas".into(),
                    lat: 30.27,
                    lon: -97.74,
                    country_code: "US".into(),
                }),
                query: "78701".into(),
                ..WeatherSettings::default()
            },
        )
        .expect("settings");
        let listed = crate::personal_locations::view(&config);
        assert_eq!(listed.locations.len(), 1);
        assert_eq!(listed.locations[0].lat, 30.27);
        let view = view(&config);
        let place = view.place.expect("active");
        assert_eq!(place.label, "River City, Texas");
        assert_eq!(place.lon, -97.74);
    }
}
