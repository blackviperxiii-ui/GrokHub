//! Personal saved locations. Pulse Weather and other consumers read the
//! active row. An existing `pulseWeather.place` migrates in as active.

use serde::{Deserialize, Serialize};

use crate::pulse_weather::{self as wx, Place};

pub const SETTINGS_KEY: &str = "personalLocations";
pub const SEARCH_COUNT: u32 = 8;
pub const UNSET_NOTE: &str = "Add a location in Personal → Locations to get the daily forecast.";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationHit {
    pub city: String,
    pub region: String,
    pub country: String,
    pub country_code: String,
    pub lat: f64,
    pub lon: f64,
    pub timezone: String,
}

impl LocationHit {
    pub fn place_label(&self) -> String {
        display_place(&self.city, &self.region)
    }

    pub fn to_place(&self) -> Place {
        Place {
            label: self.place_label(),
            lat: self.lat,
            lon: self.lon,
            country_code: self.country_code.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLocation {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub city: String,
    pub region: String,
    pub country: String,
    pub country_code: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub timezone: String,
}

impl SavedLocation {
    pub fn from_hit(hit: &LocationHit, label: &str) -> Self {
        Self {
            id: location_id(hit.lat, hit.lon),
            label: label.trim().to_string(),
            city: hit.city.clone(),
            region: hit.region.clone(),
            country: hit.country.clone(),
            country_code: hit.country_code.clone(),
            lat: hit.lat,
            lon: hit.lon,
            timezone: hit.timezone.clone(),
        }
    }

    pub fn from_place(place: &Place) -> Self {
        let (city, region) = split_place_label(&place.label);
        Self {
            id: location_id(place.lat, place.lon),
            label: String::new(),
            city,
            region,
            country: String::new(),
            country_code: place.country_code.clone(),
            lat: place.lat,
            lon: place.lon,
            timezone: String::new(),
        }
    }

    pub fn to_place(&self) -> Place {
        Place {
            label: if self.label.is_empty() {
                display_place(&self.city, &self.region)
            } else {
                self.label.clone()
            },
            lat: self.lat,
            lon: self.lon,
            country_code: self.country_code.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationsFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_id: Option<String>,
    #[serde(default)]
    pub locations: Vec<SavedLocation>,
}

impl LocationsFile {
    pub fn active(&self) -> Option<&SavedLocation> {
        let id = self.active_id.as_deref()?;
        self.locations.iter().find(|row| row.id == id)
    }

    pub fn active_place(&self) -> Option<Place> {
        self.active().map(SavedLocation::to_place)
    }
}

pub fn location_id(lat: f64, lon: f64) -> String {
    format!("{lat:.4},{lon:.4}")
}

pub fn display_place(city: &str, region: &str) -> String {
    if region.is_empty() {
        city.to_string()
    } else {
        format!("{city}, {region}")
    }
}

fn split_place_label(label: &str) -> (String, String) {
    match label.split_once(',') {
        Some((city, region)) => (city.trim().to_string(), region.trim().to_string()),
        None => (label.trim().to_string(), String::new()),
    }
}

pub fn search_url(query: &str) -> String {
    format!(
        "{}?name={}&count={SEARCH_COUNT}&language=en&format=json",
        wx::GEOCODE,
        crate::pulse_sources::query_value(query.trim())
    )
}

pub fn parse_hits(json: &str) -> Vec<LocationHit> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(rows) = v.get("results").and_then(|r| r.as_array()) else {
        return Vec::new();
    };
    rows.iter().filter_map(hit_from_row).collect()
}

fn hit_from_row(row: &serde_json::Value) -> Option<LocationHit> {
    let city = row.get("name")?.as_str()?.trim();
    if city.is_empty() {
        return None;
    }
    Some(LocationHit {
        city: city.to_string(),
        region: row
            .get("admin1")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        country: row
            .get("country")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
        country_code: row
            .get("country_code")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase(),
        lat: row.get("latitude")?.as_f64()?,
        lon: row.get("longitude")?.as_f64()?,
        timezone: row
            .get("timezone")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string(),
    })
}

/// When the list is empty and Pulse Weather still has a place, keep that
/// place as the active saved location. Existing rows stay as they are.
pub fn migrate_from_place(file: &mut LocationsFile, place: Option<&Place>) -> bool {
    if !file.locations.is_empty() {
        return false;
    }
    let Some(place) = place else {
        return false;
    };
    let row = SavedLocation::from_place(place);
    file.active_id = Some(row.id.clone());
    file.locations.push(row);
    true
}

pub fn add_location(file: &mut LocationsFile, hit: &LocationHit, label: &str) -> SavedLocation {
    let row = SavedLocation::from_hit(hit, label);
    if let Some(existing) = file.locations.iter_mut().find(|saved| saved.id == row.id) {
        if !row.label.is_empty() {
            existing.label = row.label.clone();
        }
        file.active_id = Some(existing.id.clone());
        return existing.clone();
    }
    file.active_id = Some(row.id.clone());
    file.locations.push(row.clone());
    row
}

pub fn set_active(file: &mut LocationsFile, id: &str) -> Result<(), String> {
    if file.locations.iter().any(|row| row.id == id) {
        file.active_id = Some(id.to_string());
        Ok(())
    } else {
        Err("That location is not saved.".into())
    }
}

pub fn remove_location(file: &mut LocationsFile, id: &str) -> Result<(), String> {
    let before = file.locations.len();
    file.locations.retain(|row| row.id != id);
    if file.locations.len() == before {
        return Err("That location is not saved.".into());
    }
    if file.active_id.as_deref() == Some(id) {
        file.active_id = file.locations.first().map(|row| row.id.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(
        city: &str,
        region: &str,
        country: &str,
        code: &str,
        lat: f64,
        lon: f64,
        tz: &str,
    ) -> LocationHit {
        LocationHit {
            city: city.into(),
            region: region.into(),
            country: country.into(),
            country_code: code.into(),
            lat,
            lon,
            timezone: tz.into(),
        }
    }

    #[test]
    fn parse_hits_keeps_city_region_country_coords_and_timezone() {
        let hits = parse_hits(
            r#"{"results":[
              {"name":"River City","admin1":"Texas","country":"United States","country_code":"us","latitude":30.27,"longitude":-97.74,"timezone":"America/Chicago"},
              {"name":"River City","admin1":"Iowa","country":"United States","country_code":"US","latitude":41.0,"longitude":-91.6,"timezone":"America/Chicago"}
            ]}"#,
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].city, "River City");
        assert_eq!(hits[0].region, "Texas");
        assert_eq!(hits[0].country, "United States");
        assert_eq!(hits[0].country_code, "US");
        assert_eq!(hits[0].lat, 30.27);
        assert_eq!(hits[0].lon, -97.74);
        assert_eq!(hits[0].timezone, "America/Chicago");
        assert_eq!(hits[1].region, "Iowa");
        assert!(search_url("78701").contains("count=8"));
        assert!(parse_hits("not json").is_empty());
    }

    #[test]
    fn add_switch_and_remove_keep_one_active() {
        let mut file = LocationsFile::default();
        let home = add_location(
            &mut file,
            &hit(
                "River City",
                "Texas",
                "United States",
                "US",
                30.27,
                -97.74,
                "America/Chicago",
            ),
            "Home",
        );
        let work = add_location(
            &mut file,
            &hit(
                "Lake Town",
                "Texas",
                "United States",
                "US",
                31.0,
                -97.0,
                "America/Chicago",
            ),
            "Work",
        );
        assert_eq!(file.locations.len(), 2);
        assert_eq!(file.active_id.as_deref(), Some(work.id.as_str()));
        set_active(&mut file, &home.id).expect("switch");
        assert_eq!(file.active().map(|row| row.label.as_str()), Some("Home"));
        remove_location(&mut file, &home.id).expect("remove");
        assert_eq!(file.locations.len(), 1);
        assert_eq!(file.active_id.as_deref(), Some(work.id.as_str()));
        remove_location(&mut file, &work.id).expect("last");
        assert!(file.locations.is_empty());
        assert!(file.active_id.is_none());
    }

    #[test]
    fn migrate_from_pulse_weather_place_keeps_the_saved_place() {
        let mut file = LocationsFile::default();
        let place = Place {
            label: "River City, Texas".into(),
            lat: 30.27,
            lon: -97.74,
            country_code: "US".into(),
        };
        assert!(migrate_from_place(&mut file, Some(&place)));
        assert_eq!(file.locations.len(), 1);
        assert_eq!(file.locations[0].city, "River City");
        assert_eq!(file.locations[0].region, "Texas");
        assert_eq!(file.locations[0].lat, 30.27);
        assert_eq!(file.locations[0].lon, -97.74);
        assert_eq!(file.locations[0].country_code, "US");
        assert_eq!(file.active_place().unwrap().label, "River City, Texas");
        assert!(!migrate_from_place(&mut file, Some(&place)));
        assert_eq!(file.locations.len(), 1);
    }
}
