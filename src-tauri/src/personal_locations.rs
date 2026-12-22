//! Shell Personal locations: `app.json` `personalLocations`, Open-Meteo search,
//! and the one-time migrate of `pulseWeather.place`.

use std::path::Path;

use nyx_core::personal_locations::{
    self as loc, LocationHit, LocationsFile, SavedLocation, SETTINGS_KEY,
};
use nyx_core::pulse_weather::{self as wx, Place};
use serde::Serialize;

use crate::pulse_weather::{self, WeatherNet};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationsView {
    pub active_id: Option<String>,
    pub locations: Vec<SavedLocation>,
}

impl From<LocationsFile> for LocationsView {
    fn from(file: LocationsFile) -> Self {
        Self {
            active_id: file.active_id,
            locations: file.locations,
        }
    }
}

fn read_file(config_dir: &Path) -> LocationsFile {
    nyx_core::app_json::read(config_dir)
        .ok()
        .and_then(|map| map.get(SETTINGS_KEY).cloned())
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn write_file(config_dir: &Path, file: &LocationsFile) -> Result<(), String> {
    nyx_core::app_json::patch(
        config_dir,
        &[(
            SETTINGS_KEY,
            serde_json::to_value(file).map_err(|e| e.to_string())?,
        )],
    )
}

fn weather_place(config_dir: &Path) -> Option<Place> {
    nyx_core::app_json::read(config_dir)
        .ok()
        .and_then(|map| map.get(wx::SETTINGS_KEY).cloned())
        .and_then(|v| serde_json::from_value::<wx::WeatherSettings>(v).ok())
        .and_then(|settings| settings.place)
}

fn sync_weather_place(config_dir: &Path, place: Option<Place>) -> Result<(), String> {
    let mut settings = pulse_weather::load_settings_raw(config_dir);
    settings.place = place.clone();
    if let Some(place) = &place {
        if settings.query.is_empty() {
            settings.query = place.label.clone();
        }
    } else {
        settings.query.clear();
    }
    nyx_core::app_json::patch(
        config_dir,
        &[(
            wx::SETTINGS_KEY,
            serde_json::to_value(&settings).map_err(|e| e.to_string())?,
        )],
    )
}

/// Load the saved list, migrating an existing Pulse Weather place once.
pub fn load(config_dir: &Path) -> LocationsFile {
    let mut file = read_file(config_dir);
    if loc::migrate_from_place(&mut file, weather_place(config_dir).as_ref()) {
        let _ = write_file(config_dir, &file);
    }
    file
}

pub fn view(config_dir: &Path) -> LocationsView {
    load(config_dir).into()
}

pub fn active_place(config_dir: &Path) -> Option<Place> {
    load(config_dir).active_place()
}

fn persist(config_dir: &Path, file: &LocationsFile) -> Result<LocationsView, String> {
    write_file(config_dir, file)?;
    sync_weather_place(config_dir, file.active_place())?;
    Ok(file.clone().into())
}

pub fn search(
    _config_dir: &Path,
    query: &str,
    net: &dyn WeatherNet,
) -> Result<Vec<LocationHit>, String> {
    let query = query.trim();
    if query.len() < 2 {
        return Ok(Vec::new());
    }
    let (status, body) = net.get(
        &loc::search_url(query),
        nyx_agent::USER_AGENT,
        "application/json",
    )?;
    if status != 200 {
        return Err(format!("Couldn't look up that place (HTTP {status})."));
    }
    Ok(loc::parse_hits(&body))
}

pub fn add(config_dir: &Path, hit: LocationHit, label: &str) -> Result<LocationsView, String> {
    let mut file = load(config_dir);
    loc::add_location(&mut file, &hit, label);
    persist(config_dir, &file)
}

pub fn set_active(config_dir: &Path, id: &str) -> Result<LocationsView, String> {
    let mut file = load(config_dir);
    loc::set_active(&mut file, id)?;
    persist(config_dir, &file)
}

pub fn remove(config_dir: &Path, id: &str) -> Result<LocationsView, String> {
    let mut file = load(config_dir);
    loc::remove_location(&mut file, id)?;
    persist(config_dir, &file)
}

/// When weather itself saved a place (profile or IP lookup), keep it in the
/// Personal list as the active location.
pub fn adopt_place(config_dir: &Path, place: &Place) -> Result<(), String> {
    let mut file = load(config_dir);
    if file
        .locations
        .iter()
        .any(|row| row.id == loc::location_id(place.lat, place.lon))
    {
        loc::set_active(&mut file, &loc::location_id(place.lat, place.lon))?;
    } else {
        let hit = LocationHit {
            city: place
                .label
                .split(',')
                .next()
                .unwrap_or(&place.label)
                .trim()
                .to_string(),
            region: place
                .label
                .split_once(',')
                .map(|(_, rest)| rest.trim().to_string())
                .unwrap_or_default(),
            country: String::new(),
            country_code: place.country_code.clone(),
            lat: place.lat,
            lon: place.lon,
            timezone: String::new(),
        };
        loc::add_location(&mut file, &hit, "");
    }
    write_file(config_dir, &file)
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

    fn dirs(name: &str) -> (std::path::PathBuf, nyx_agent::perm::ConfigGuard) {
        let config = std::env::temp_dir().join(format!(
            "grokhub-shell-locations-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&config);
        std::fs::create_dir_all(&config).expect("cfg");
        let guard = nyx_agent::perm::ConfigGuard::set(&config);
        (config, guard)
    }

    const HITS: &str = r#"{"results":[
      {"name":"River City","admin1":"Texas","country":"United States","country_code":"US","latitude":30.27,"longitude":-97.74,"timezone":"America/Chicago"},
      {"name":"River City","admin1":"Iowa","country":"United States","country_code":"US","latitude":41.01,"longitude":-91.66,"timezone":"America/Chicago"}
    ]}"#;

    #[test]
    fn search_returns_more_than_one_hit_with_timezone() {
        let (config, _guard) = dirs("search");
        let net = FakeNet::new();
        net.put(&loc::search_url("River City"), 200, HITS);
        let hits = search(&config, "River City", &net).expect("hits");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].city, "River City");
        assert_eq!(hits[0].region, "Texas");
        assert_eq!(hits[0].country, "United States");
        assert_eq!(hits[0].timezone, "America/Chicago");
        assert_eq!(hits[1].region, "Iowa");
    }

    #[test]
    fn add_switch_delete_and_weather_reads_the_active_place() {
        let (config, _guard) = dirs("crud");
        let home = loc::parse_hits(HITS)[0].clone();
        let work = loc::parse_hits(HITS)[1].clone();
        add(&config, home.clone(), "Home").expect("home");
        add(&config, work.clone(), "Work").expect("work");
        let listed = view(&config);
        assert_eq!(listed.locations.len(), 2);
        assert_eq!(
            listed.active_id.as_deref(),
            Some(loc::location_id(work.lat, work.lon).as_str())
        );
        set_active(&config, &loc::location_id(home.lat, home.lon)).expect("switch");
        let weather = pulse_weather::view(&config);
        let place = weather.place.expect("active");
        assert_eq!(place.label, "Home");
        assert_eq!(place.lat, 30.27);
        remove(&config, &loc::location_id(home.lat, home.lon)).expect("remove");
        let after = view(&config);
        assert_eq!(after.locations.len(), 1);
        assert_eq!(after.locations[0].label, "Work");
        let weather = pulse_weather::view(&config);
        assert_eq!(weather.place.expect("work").lat, 41.01);
    }

    #[test]
    fn load_migrates_pulse_weather_place_as_active() {
        let (config, _guard) = dirs("migrate");
        nyx_core::app_json::patch(
            &config,
            &[(
                wx::SETTINGS_KEY,
                serde_json::json!({
                    "enabled": true,
                    "units": "fahrenheit",
                    "query": "78701",
                    "place": {
                        "label": "River City, Texas",
                        "lat": 30.27,
                        "lon": -97.74,
                        "countryCode": "US"
                    }
                }),
            )],
        )
        .expect("weather");
        let listed = view(&config);
        assert_eq!(listed.locations.len(), 1);
        assert_eq!(listed.locations[0].city, "River City");
        assert_eq!(listed.locations[0].region, "Texas");
        assert_eq!(listed.locations[0].lat, 30.27);
        assert_eq!(
            listed.active_id.as_deref(),
            Some(listed.locations[0].id.as_str())
        );
        let weather = pulse_weather::view(&config);
        let place = weather.place.expect("kept");
        assert_eq!(place.label, "River City, Texas");
        assert_eq!(place.lat, 30.27);
        assert_eq!(place.lon, -97.74);
        assert_eq!(place.country_code, "US");
    }
}
