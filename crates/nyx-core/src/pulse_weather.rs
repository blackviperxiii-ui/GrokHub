//! Pulse Weather: Open-Meteo daily forecast and NWS alerts. No API key and no
//! model call. The shell fetches; this module parses, schedules, and shapes cards.

use serde::{Deserialize, Serialize};

use crate::pulse::PulseMeta;
use crate::pulse_sources::query_value;
use crate::update_feed::{digest_card, UpdateCard, UpdateStatus};

pub const SETTINGS_KEY: &str = "pulseWeather";
pub const STATE_FILE: &str = "pulse-weather.json";
pub const FORECAST_HOUR: u32 = 5;
pub const FORECAST_PREFIX: &str = "weather:forecast:";
pub const ALERT_PREFIX: &str = "weather:nws:";
pub const UNSET_NOTE: &str = crate::personal_locations::UNSET_NOTE;
pub const NWS_USER_AGENT: &str =
    "GrokHub Pulse Weather (https://github.com/blackviperxiii-ui/GrokHub)";
pub const OPEN_METEO: &str = "https://api.open-meteo.com/v1/forecast";
pub const GEOCODE: &str = "https://geocoding-api.open-meteo.com/v1/search";
pub const NWS_ALERTS: &str = "https://api.weather.gov/alerts/active";
pub const IP_GEO: &str = "https://ipwho.is/";

const TITLE_CHARS: usize = 72;
const SUMMARY_CHARS: usize = 220;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Units {
    #[default]
    Fahrenheit,
    Celsius,
}

impl Units {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fahrenheit => "fahrenheit",
            Self::Celsius => "celsius",
        }
    }

    pub fn temp_suffix(self) -> &'static str {
        match self {
            Self::Fahrenheit => "°F",
            Self::Celsius => "°C",
        }
    }

    pub fn wind_unit(self) -> &'static str {
        match self {
            Self::Fahrenheit => "mph",
            Self::Celsius => "kmh",
        }
    }

    pub fn wind_label(self) -> &'static str {
        match self {
            Self::Fahrenheit => "mph",
            Self::Celsius => "km/h",
        }
    }

    pub fn parse(raw: &str) -> Self {
        if raw.eq_ignore_ascii_case("celsius") || raw.eq_ignore_ascii_case("c") {
            Self::Celsius
        } else {
            Self::Fahrenheit
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub label: String,
    pub lat: f64,
    pub lon: f64,
    pub country_code: String,
}

impl Place {
    pub fn in_us(&self) -> bool {
        self.country_code.eq_ignore_ascii_case("US")
    }
}

fn enabled_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeatherSettings {
    #[serde(default = "enabled_default")]
    pub enabled: bool,
    #[serde(default)]
    pub units: Units,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub query: String,
}

impl Default for WeatherSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            units: Units::Fahrenheit,
            place: None,
            query: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeatherState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_forecast_ymd: Option<String>,
    #[serde(default)]
    pub last_alerts_ms: u64,
    #[serde(default)]
    pub locate_tried: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    pub current: f64,
    pub high: f64,
    pub low: f64,
    pub weather_code: u32,
    pub precip_pct: u32,
    pub wind: f64,
    pub gusts: f64,
    pub uv: f64,
    pub sunrise: String,
    pub sunset: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Warning,
    Watch,
    Advisory,
}

impl AlertKind {
    pub fn of(event: &str) -> Self {
        let lower = event.to_ascii_lowercase();
        if lower.contains("warning") {
            Self::Warning
        } else if lower.contains("watch") {
            Self::Watch
        } else {
            Self::Advisory
        }
    }

    pub fn bypasses_quiet(self) -> bool {
        matches!(self, Self::Warning | Self::Watch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub id: String,
    pub event: String,
    pub headline: String,
    pub severity: String,
    pub effective_ms: Option<u64>,
    pub expires_ms: Option<u64>,
    pub summary: String,
    pub details: String,
    pub url: String,
    pub kind: AlertKind,
}

/// Local calendar day, hour and minute for a UTC offset in minutes.
pub fn local_parts(now_ms: u64, offset_min: i32) -> (String, u32, u32) {
    let local_ms = now_ms as i64 + i64::from(offset_min) * 60_000;
    let days = local_ms.div_euclid(86_400_000);
    let rem = local_ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let hour = (rem / 3_600_000) as u32;
    let minute = ((rem % 3_600_000) / 60_000) as u32;
    (format!("{y:04}-{m:02}-{d:02}"), hour, minute)
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

/// Once per local calendar day from 5:00 AM. Quiet hours do not move this.
pub fn forecast_due(now_ms: u64, offset_min: i32, last_ymd: Option<&str>) -> bool {
    let (ymd, hour, _) = local_parts(now_ms, offset_min);
    hour >= FORECAST_HOUR && last_ymd != Some(ymd.as_str())
}

/// Regular Pulse cadence, plus app open. Quiet hours do not block the fetch.
pub fn alerts_due(last_ms: u64, now_ms: u64, every_ms: u64, just_opened: bool) -> bool {
    crate::pulse_sources::check_due(last_ms, now_ms, every_ms, just_opened)
}

pub fn forecast_url(place: &Place, units: Units) -> String {
    format!(
        "{OPEN_METEO}?latitude={:.4}&longitude={:.4}&current=temperature_2m,weather_code,wind_speed_10m,wind_gusts_10m&daily=weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max,wind_speed_10m_max,wind_gusts_10m_max,uv_index_max,sunrise,sunset&timezone=auto&forecast_days=1&temperature_unit={}&wind_speed_unit={}",
        place.lat,
        place.lon,
        units.as_str(),
        units.wind_unit()
    )
}

pub fn geocode_url(query: &str) -> String {
    format!(
        "{GEOCODE}?name={}&count=1&language=en&format=json",
        query_value(query.trim())
    )
}

pub fn nws_url(place: &Place) -> String {
    format!("{NWS_ALERTS}?point={:.4},{:.4}", place.lat, place.lon)
}

pub fn wmo(code: u32) -> (&'static str, &'static str) {
    match code {
        0 => ("Clear", "☀️"),
        1 => ("Mostly clear", "🌤️"),
        2 => ("Partly cloudy", "⛅"),
        3 => ("Overcast", "☁️"),
        45 | 48 => ("Fog", "🌫️"),
        51 | 53 | 55 => ("Drizzle", "🌦️"),
        56 | 57 => ("Freezing drizzle", "🌧️"),
        61 | 63 | 65 => ("Rain", "🌧️"),
        66 | 67 => ("Freezing rain", "🌧️"),
        71 | 73 | 75 | 77 => ("Snow", "❄️"),
        80..=82 => ("Rain showers", "🌦️"),
        85 | 86 => ("Snow showers", "🌨️"),
        95 => ("Thunderstorm", "⛈️"),
        96 | 99 => ("Thunderstorm with hail", "⛈️"),
        _ => ("Unknown", "🌡️"),
    }
}

pub fn parse_forecast(json: &str) -> Option<Forecast> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let daily = v.get("daily")?;
    let current = v.get("current");
    let high = first_f64(daily, "temperature_2m_max")?;
    let low = first_f64(daily, "temperature_2m_min")?;
    let weather_code = first_u32(daily, "weather_code")
        .or_else(|| current.and_then(|c| c.get("weather_code")?.as_u64().map(|n| n as u32)))
        .unwrap_or(0);
    Some(Forecast {
        current: current
            .and_then(|c| c.get("temperature_2m")?.as_f64())
            .unwrap_or(high),
        high,
        low,
        weather_code,
        precip_pct: first_u32(daily, "precipitation_probability_max").unwrap_or(0),
        wind: first_f64(daily, "wind_speed_10m_max")
            .or_else(|| current.and_then(|c| c.get("wind_speed_10m")?.as_f64()))
            .unwrap_or(0.0),
        gusts: first_f64(daily, "wind_gusts_10m_max")
            .or_else(|| current.and_then(|c| c.get("wind_gusts_10m")?.as_f64()))
            .unwrap_or(0.0),
        uv: first_f64(daily, "uv_index_max").unwrap_or(0.0),
        sunrise: first_str(daily, "sunrise").unwrap_or_default(),
        sunset: first_str(daily, "sunset").unwrap_or_default(),
    })
}

fn first_f64(obj: &serde_json::Value, key: &str) -> Option<f64> {
    obj.get(key)?.as_array()?.first()?.as_f64()
}

fn first_u32(obj: &serde_json::Value, key: &str) -> Option<u32> {
    let n = obj.get(key)?.as_array()?.first()?;
    n.as_u64()
        .map(|v| v as u32)
        .or_else(|| n.as_f64().map(|v| v.round() as u32))
}

fn first_str(obj: &serde_json::Value, key: &str) -> Option<String> {
    Some(obj.get(key)?.as_array()?.first()?.as_str()?.to_string())
}

pub fn parse_geocode(json: &str) -> Option<Place> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let row = v.get("results")?.as_array()?.first()?;
    let name = row.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let admin = row
        .get("admin1")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    let country = row
        .get("country_code")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let label = if admin.is_empty() {
        name.to_string()
    } else {
        format!("{name}, {admin}")
    };
    Some(Place {
        label,
        lat: row.get("latitude")?.as_f64()?,
        lon: row.get("longitude")?.as_f64()?,
        country_code: country,
    })
}

pub fn parse_ipwho(json: &str) -> Option<Place> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    if v.get("success").and_then(|s| s.as_bool()) == Some(false) {
        return None;
    }
    let city = v.get("city").and_then(|x| x.as_str()).unwrap_or("").trim();
    if city.is_empty() {
        return None;
    }
    let region = v
        .get("region")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    let country = v
        .get("country_code")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let label = if region.is_empty() {
        city.to_string()
    } else {
        format!("{city}, {region}")
    };
    Some(Place {
        label,
        lat: v.get("latitude")?.as_f64()?,
        lon: v.get("longitude")?.as_f64()?,
        country_code: country,
    })
}

/// A city or ZIP named in the profile text. Never invents a place.
pub fn location_query_from_profile(text: &str) -> Option<String> {
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches(['-', '*', '#']).trim();
        let lower = line.to_ascii_lowercase();
        for prefix in [
            "lives in ",
            "location:",
            "location ",
            "city:",
            "city ",
            "home:",
            "based in ",
        ] {
            if let Some(rest) = lower.strip_prefix(prefix) {
                let start = line.len() - rest.len();
                let value = line[start..].trim().trim_matches(['"', '\'', '.']);
                if value.len() >= 2 {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

pub fn parse_alerts(json: &str) -> Vec<Alert> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(features) = v.get("features").and_then(|f| f.as_array()) else {
        return Vec::new();
    };
    features.iter().filter_map(parse_alert_feature).collect()
}

fn parse_alert_feature(feature: &serde_json::Value) -> Option<Alert> {
    let props = feature.get("properties").unwrap_or(feature);
    let id = props
        .get("id")
        .and_then(|x| x.as_str())
        .or_else(|| feature.get("id").and_then(|x| x.as_str()))
        .unwrap_or("")
        .trim();
    if id.is_empty() {
        return None;
    }
    let event = props
        .get("event")
        .and_then(|x| x.as_str())
        .unwrap_or("Weather alert")
        .trim()
        .to_string();
    let headline = props
        .get("headline")
        .and_then(|x| x.as_str())
        .unwrap_or(event.as_str())
        .trim()
        .to_string();
    let details = props
        .get("description")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let summary = clip(
        props
            .get("headline")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(details.as_str()),
        SUMMARY_CHARS,
    );
    let url = nws_link(feature, props, id);
    Some(Alert {
        id: id.to_string(),
        kind: AlertKind::of(&event),
        event,
        headline,
        severity: props
            .get("severity")
            .and_then(|x| x.as_str())
            .unwrap_or("Unknown")
            .to_string(),
        effective_ms: props
            .get("effective")
            .and_then(|x| x.as_str())
            .and_then(parse_iso_ms),
        expires_ms: props
            .get("ends")
            .and_then(|x| x.as_str())
            .or_else(|| props.get("expires").and_then(|x| x.as_str()))
            .and_then(parse_iso_ms),
        summary,
        details,
        url,
    })
}

fn nws_link(feature: &serde_json::Value, props: &serde_json::Value, id: &str) -> String {
    for candidate in [
        feature.get("id").and_then(|x| x.as_str()),
        props.get("@id").and_then(|x| x.as_str()),
        Some(id),
    ]
    .into_iter()
    .flatten()
    {
        if candidate.starts_with("https://") {
            return candidate.to_string();
        }
    }
    format!("https://api.weather.gov/alerts/{id}")
}

pub fn parse_iso_ms(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let (date, rest) = raw.split_once('T')?;
    let mut ymd = date.split('-');
    let y: i32 = ymd.next()?.parse().ok()?;
    let m: u32 = ymd.next()?.parse().ok()?;
    let d: u32 = ymd.next()?.parse().ok()?;
    let (time, offset_min) = split_offset(rest)?;
    let mut hms = time.split(':');
    let h: u32 = hms.next()?.parse().ok()?;
    let mi: u32 = hms.next()?.parse().ok()?;
    let sec_raw = hms.next().unwrap_or("0");
    let sec: u32 = sec_raw.split(['.', 'Z', '+', '-']).next()?.parse().ok()?;
    let days = days_from_civil(y, m, d);
    let secs = days * 86_400 + i64::from(h) * 3600 + i64::from(mi) * 60 + i64::from(sec)
        - i64::from(offset_min) * 60;
    u64::try_from(secs.saturating_mul(1000)).ok()
}

fn split_offset(rest: &str) -> Option<(&str, i32)> {
    if let Some(time) = rest.strip_suffix('Z') {
        return Some((time, 0));
    }
    if let Some(i) = rest.rfind('+') {
        return Some((&rest[..i], parse_offset(&rest[i + 1..])?));
    }
    if let Some(i) = rest.rfind('-') {
        if i > 0 {
            return Some((&rest[..i], -parse_offset(&rest[i + 1..])?));
        }
    }
    Some((rest, 0))
}

fn parse_offset(raw: &str) -> Option<i32> {
    let raw = raw.trim();
    if let Some((h, m)) = raw.split_once(':') {
        Some(h.parse::<i32>().ok()? * 60 + m.parse::<i32>().ok()?)
    } else if raw.len() == 4 {
        Some(raw[..2].parse::<i32>().ok()? * 60 + raw[2..].parse::<i32>().ok()?)
    } else {
        Some(raw.parse::<i32>().ok()? * 60)
    }
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let mut y = i64::from(y);
    let m = i64::from(m);
    let d = i64::from(d);
    y -= i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn clip(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn local_clock(ms: u64, offset_min: i32) -> String {
    let (_, hour, minute) = local_parts(ms, offset_min);
    let (h12, ampm) = match hour {
        0 => (12, "AM"),
        1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        _ => (hour - 12, "PM"),
    };
    format!("{h12}:{minute:02} {ampm}")
}

fn hhmm_from_iso_local(raw: &str) -> String {
    raw.split('T')
        .nth(1)
        .map(|t| t.chars().take(5).collect())
        .unwrap_or_default()
}

pub fn forecast_source_id(ymd: &str) -> String {
    format!("{FORECAST_PREFIX}{ymd}")
}

pub fn alert_source_id(id: &str) -> String {
    format!("{ALERT_PREFIX}{id}")
}

pub fn is_weather_card(card: &UpdateCard) -> bool {
    card.source_id.starts_with(FORECAST_PREFIX) || card.source_id.starts_with(ALERT_PREFIX)
}

pub fn is_alert_card(card: &UpdateCard) -> bool {
    card.source_id.starts_with(ALERT_PREFIX)
}

pub fn forecast_card(
    forecast: &Forecast,
    place: &Place,
    units: Units,
    ymd: &str,
    now_ms: u64,
) -> UpdateCard {
    let (label, icon) = wmo(forecast.weather_code);
    let title = clip(
        &format!(
            "{}: {} / {}",
            place.label,
            temp(forecast.high, units),
            temp(forecast.low, units)
        ),
        TITLE_CHARS,
    );
    let body = format!(
        "{label}. Now {}. Rain {}%. Wind {} {} gusts {} {}.",
        temp(forecast.current, units),
        forecast.precip_pct,
        round1(forecast.wind),
        units.wind_label(),
        round1(forecast.gusts),
        units.wind_label()
    );
    let mut card = digest_card(&forecast_source_id(ymd), &title, &body, now_ms);
    card.pulse = PulseMeta {
        source_name: Some("Weather".into()),
        icon: Some(icon.into()),
        weather: Some(crate::pulse::WeatherCardMeta {
            kind: "forecast".into(),
            severity: String::new(),
            expires_at: None,
        }),
        ..PulseMeta::default()
    };
    card.details = Some(format!(
        "High {} · Low {} · UV {} · Sunrise {} · Sunset {}",
        temp(forecast.high, units),
        temp(forecast.low, units),
        round1(forecast.uv),
        hhmm_from_iso_local(&forecast.sunrise),
        hhmm_from_iso_local(&forecast.sunset)
    ));
    card
}

pub fn alert_card(alert: &Alert, now_ms: u64, offset_min: i32, held: bool) -> UpdateCard {
    let title = clip(
        if alert.headline.is_empty() {
            &alert.event
        } else {
            &alert.headline
        },
        TITLE_CHARS,
    );
    let until = alert
        .expires_ms
        .map(|ms| format!(" Until {}.", local_clock(ms, offset_min)))
        .unwrap_or_default();
    let body = format!("{} · {}.{until}", alert.event, alert.severity);
    let mut card = digest_card(&alert_source_id(&alert.id), &title, &body, now_ms);
    card.held = held;
    card.expires_at = alert.expires_ms;
    if !alert.url.is_empty() {
        card.citations = vec![alert.url.clone()];
    }
    card.details = if alert.details.is_empty() {
        None
    } else {
        Some(alert.details.clone())
    };
    card.pulse = PulseMeta {
        source_name: Some("NWS".into()),
        icon: Some("⚠️".into()),
        weather: Some(crate::pulse::WeatherCardMeta {
            kind: "alert".into(),
            severity: alert.severity.clone(),
            expires_at: alert.expires_ms,
        }),
        ..PulseMeta::default()
    };
    card
}

fn temp(n: f64, units: Units) -> String {
    format!("{}{}", n.round() as i32, units.temp_suffix())
}

fn round1(n: f64) -> String {
    format!("{:.0}", n.round())
}

/// Insert or refresh today's forecast. Older forecast cards are dismissed.
pub fn upsert_forecast(cards: &mut Vec<UpdateCard>, card: UpdateCard) -> usize {
    let source = card.source_id.clone();
    let mut changed = 0;
    for existing in cards.iter_mut() {
        if existing.source_id.starts_with(FORECAST_PREFIX)
            && existing.source_id != source
            && existing.status != UpdateStatus::Dismissed
        {
            existing.status = UpdateStatus::Dismissed;
            changed += 1;
        }
    }
    if let Some(existing) = cards.iter_mut().find(|c| c.source_id == source) {
        if existing.status == UpdateStatus::Dismissed {
            return changed;
        }
        existing.title = card.title;
        existing.body = card.body;
        existing.details = card.details;
        existing.pulse = card.pulse;
        return changed + 1;
    }
    cards.push(card);
    changed + 1
}

/// Dedupe by NWS id, update in place, dismiss expired or missing alerts, and
/// hold advisories while quiet hours are on.
pub fn reconcile_alerts(
    cards: &mut Vec<UpdateCard>,
    alerts: &[Alert],
    now_ms: u64,
    offset_min: i32,
    quiet: bool,
) -> usize {
    let mut changed = 0;
    let live: Vec<&Alert> = alerts
        .iter()
        .filter(|a| a.expires_ms.is_none_or(|exp| exp > now_ms))
        .collect();
    for alert in &live {
        let source = alert_source_id(&alert.id);
        let held = quiet && !alert.kind.bypasses_quiet();
        if let Some(existing) = cards.iter_mut().find(|c| c.source_id == source) {
            if existing.status == UpdateStatus::Dismissed {
                continue;
            }
            let fresh = alert_card(alert, existing.created_at, offset_min, held);
            existing.title = fresh.title;
            existing.body = fresh.body;
            existing.details = fresh.details;
            existing.citations = fresh.citations;
            existing.expires_at = fresh.expires_at;
            existing.held = held;
            existing.pulse = fresh.pulse;
            changed += 1;
            continue;
        }
        cards.push(alert_card(alert, now_ms, offset_min, held));
        changed += 1;
    }
    let live_ids: Vec<String> = live.iter().map(|a| alert_source_id(&a.id)).collect();
    for card in cards.iter_mut() {
        if !is_alert_card(card) || card.status == UpdateStatus::Dismissed {
            continue;
        }
        let expired = card.expires_at.is_some_and(|exp| exp <= now_ms);
        if expired || !live_ids.iter().any(|id| id == &card.source_id) {
            card.status = UpdateStatus::Dismissed;
            card.held = false;
            changed += 1;
        } else if !quiet && card.held {
            card.held = false;
            changed += 1;
        }
    }
    changed
}

/// When quiet hours end, advisories that waited become visible.
pub fn release_quiet_holds(cards: &mut [UpdateCard]) -> usize {
    let mut n = 0;
    for card in cards.iter_mut() {
        if is_alert_card(card) && card.held && card.status != UpdateStatus::Dismissed {
            card.held = false;
            n += 1;
        }
    }
    n
}

pub fn retire_expired(cards: &mut [UpdateCard], now_ms: u64) -> usize {
    let mut n = 0;
    for card in cards.iter_mut() {
        if is_alert_card(card)
            && card.status != UpdateStatus::Dismissed
            && card.expires_at.is_some_and(|exp| exp <= now_ms)
        {
            card.status = UpdateStatus::Dismissed;
            card.held = false;
            n += 1;
        }
    }
    n
}

/// Active weather alerts sit at the top of the curated selection while
/// they last. The Pulse view groups posts by the viewer's calendar day and
/// reads [`alert_active`] to keep an older alert above them.
pub fn pin_alerts(
    today: &mut Vec<UpdateCard>,
    older: &mut Vec<UpdateCard>,
    now_ms: u64,
    today_max: usize,
) {
    let mut pinned = Vec::new();
    let mut rest_today = Vec::new();
    for card in today.drain(..) {
        if alert_active(&card, now_ms) {
            pinned.push(card);
        } else {
            rest_today.push(card);
        }
    }
    let mut keep_older = Vec::new();
    for card in older.drain(..) {
        if alert_active(&card, now_ms) {
            pinned.push(card);
        } else {
            keep_older.push(card);
        }
    }
    pinned.sort_by(|a, b| {
        severity_rank(b)
            .cmp(&severity_rank(a))
            .then(b.created_at.cmp(&a.created_at))
    });
    let mut next_today = pinned;
    next_today.extend(rest_today);
    if next_today.len() > today_max {
        let overflow = next_today.split_off(today_max);
        keep_older.splice(0..0, overflow);
    }
    *today = next_today;
    *older = keep_older;
}

/// A weather alert that is still in force at `now_ms`: not dismissed, not
/// held for quiet hours, and not past its expiry. The Pulse page sends this
/// with each post so an alert from an earlier day can stay on top.
pub fn alert_active(card: &UpdateCard, now_ms: u64) -> bool {
    is_alert_card(card)
        && card.status != UpdateStatus::Dismissed
        && !card.held
        && card.expires_at.is_none_or(|exp| exp > now_ms)
}

fn severity_rank(card: &UpdateCard) -> u8 {
    match card
        .pulse
        .weather
        .as_ref()
        .map(|w| w.severity.to_ascii_lowercase())
        .as_deref()
    {
        Some("extreme") => 4,
        Some("severe") => 3,
        Some("moderate") => 2,
        Some("minor") => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFSET: i32 = -360;
    /// 2026-12-20 05:00 CST
    const AT_5: u64 = 1_797_764_400_000;
    /// 2026-12-20 04:59 CST
    const AT_459: u64 = 1_797_764_340_000;
    /// 2026-12-20 10:00 CST, still the same local morning window after 5.
    const AT_10: u64 = 1_797_782_400_000;
    /// 2026-12-21 05:00 CST
    const NEXT_5: u64 = 1_797_850_800_000;
    /// 2026-12-20 22:00 CST, quiet hours.
    const AT_22: u64 = 1_797_825_600_000;

    const FORECAST_JSON: &str = r#"{
      "current":{"temperature_2m":61.4,"weather_code":2,"wind_speed_10m":8.2,"wind_gusts_10m":14.0},
      "daily":{
        "time":["2026-12-20"],
        "weather_code":[61],
        "temperature_2m_max":[68.2],
        "temperature_2m_min":[49.6],
        "precipitation_probability_max":[40],
        "wind_speed_10m_max":[12.4],
        "wind_gusts_10m_max":[22.1],
        "uv_index_max":[3.4],
        "sunrise":["2026-12-20T07:12"],
        "sunset":["2026-12-20T17:28"]
      }
    }"#;

    const NWS_JSON: &str = r#"{
      "features":[{
        "id":"https://api.weather.gov/alerts/urn:oid:1",
        "properties":{
          "id":"urn:oid:1",
          "event":"Tornado Warning",
          "severity":"Extreme",
          "headline":"Tornado Warning for Travis County",
          "description":"A tornado was spotted near the river.",
          "effective":"2026-12-20T15:00:00-06:00",
          "expires":"2026-12-20T16:00:00-06:00",
          "ends":"2026-12-20T16:00:00-06:00"
        }
      },{
        "id":"https://api.weather.gov/alerts/urn:oid:2",
        "properties":{
          "id":"urn:oid:2",
          "event":"Wind Advisory",
          "severity":"Minor",
          "headline":"Wind Advisory until evening",
          "description":"Northwest winds 25 mph.",
          "effective":"2026-12-20T12:00:00-06:00",
          "expires":"2026-12-20T21:00:00-06:00"
        }
      }]
    }"#;

    #[test]
    fn open_meteo_forecast_parses_daily_and_current() {
        let f = parse_forecast(FORECAST_JSON).expect("forecast");
        assert_eq!(f.current, 61.4);
        assert_eq!(f.high, 68.2);
        assert_eq!(f.low, 49.6);
        assert_eq!(f.weather_code, 61);
        assert_eq!(f.precip_pct, 40);
        assert_eq!(f.wind, 12.4);
        assert_eq!(f.gusts, 22.1);
        assert_eq!(f.uv, 3.4);
        assert_eq!(f.sunrise, "2026-12-20T07:12");
        assert_eq!(wmo(61), ("Rain", "🌧️"));
        let card = forecast_card(
            &f,
            &Place {
                label: "River City, Texas".into(),
                lat: 30.27,
                lon: -97.74,
                country_code: "US".into(),
            },
            Units::Fahrenheit,
            "2026-12-20",
            AT_5,
        );
        assert_eq!(card.title, "River City, Texas: 68°F / 50°F");
        assert_eq!(
            card.body.as_deref(),
            Some("Rain. Now 61°F. Rain 40%. Wind 12 mph gusts 22 mph.")
        );
        assert_eq!(card.pulse.icon.as_deref(), Some("🌧️"));
        assert_eq!(card.source_id, "weather:forecast:2026-12-20");
    }

    #[test]
    fn nws_alerts_parse_dedupe_and_expire() {
        let alerts = parse_alerts(NWS_JSON);
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[0].event, "Tornado Warning");
        assert_eq!(alerts[0].severity, "Extreme");
        assert_eq!(alerts[0].kind, AlertKind::Warning);
        assert_eq!(alerts[0].url, "https://api.weather.gov/alerts/urn:oid:1");
        assert_eq!(alerts[1].kind, AlertKind::Advisory);
        let expires = parse_iso_ms("2026-12-20T16:00:00-06:00").expect("expires");
        assert_eq!(alerts[0].expires_ms, Some(expires));

        let mut cards = Vec::new();
        assert_eq!(
            reconcile_alerts(&mut cards, &alerts, AT_10, OFFSET, false),
            2
        );
        assert_eq!(cards.len(), 2);
        assert_eq!(
            reconcile_alerts(&mut cards, &alerts, AT_10 + 60_000, OFFSET, false),
            2
        );
        assert_eq!(cards.len(), 2, "same NWS id updates in place");
        assert_eq!(cards[0].title, "Tornado Warning for Travis County");

        let after = expires + 1;
        assert_eq!(retire_expired(&mut cards, after), 1);
        assert_eq!(cards[0].status, UpdateStatus::Dismissed);
        assert_eq!(cards[1].status, UpdateStatus::Unread);
        assert_eq!(
            reconcile_alerts(&mut cards, &alerts[1..], after, OFFSET, false),
            1
        );
        assert_eq!(cards[0].status, UpdateStatus::Dismissed);
    }

    #[test]
    fn forecast_once_per_morning_from_five() {
        assert_eq!(local_parts(AT_5, OFFSET), ("2026-12-20".into(), 5, 0));
        assert!(!forecast_due(AT_459, OFFSET, None));
        assert!(forecast_due(AT_5, OFFSET, None));
        assert!(!forecast_due(AT_10, OFFSET, Some("2026-12-20")));
        assert!(forecast_due(NEXT_5, OFFSET, Some("2026-12-20")));
        // Quiet hours run 22:00–07:00; 5:00 AM is still inside that window.
        assert!(crate::quiet_hours_active("05:00", "22:00", "07:00"));
        assert!(forecast_due(AT_5, OFFSET, None));
        assert!(forecast_due(AT_22, OFFSET, Some("2026-12-19")));
    }

    #[test]
    fn quiet_hours_bypass_for_warnings_and_early_am() {
        let alerts = parse_alerts(NWS_JSON);
        let mut cards = Vec::new();
        assert!(alerts_due(0, AT_10, 90 * 60 * 1000, false));
        reconcile_alerts(&mut cards, &alerts, AT_10, OFFSET, true);
        let warning = cards
            .iter()
            .find(|c| c.source_id.ends_with("urn:oid:1"))
            .expect("warning");
        let advisory = cards
            .iter()
            .find(|c| c.source_id.ends_with("urn:oid:2"))
            .expect("advisory");
        assert!(!warning.held, "warnings bypass quiet hours");
        assert!(advisory.held, "advisories wait out quiet hours");
        assert!(forecast_due(AT_5, OFFSET, None));

        let mut today = vec![digest_card("other", "News story here", "body text", AT_10)];
        let mut older = Vec::new();
        pin_alerts(&mut today, &mut older, AT_10, 12);
        today.insert(0, warning.clone());
        pin_alerts(&mut today, &mut older, AT_10, 12);
        assert_eq!(today[0].source_id, warning.source_id);
    }

    #[test]
    fn an_alert_is_active_until_it_expires_is_dismissed_or_is_held() {
        let alerts = parse_alerts(NWS_JSON);
        let expires = parse_iso_ms("2026-12-20T16:00:00-06:00").expect("expires");
        let warning = alert_card(&alerts[0], AT_10, OFFSET, false);
        assert!(alert_active(&warning, AT_10));
        assert!(alert_active(&warning, expires - 1));
        assert!(!alert_active(&warning, expires), "expired at its end time");
        assert!(!alert_active(&warning, NEXT_5), "expired the next day");

        let mut open_ended = warning.clone();
        open_ended.expires_at = None;
        assert!(alert_active(&open_ended, NEXT_5), "no expiry stays active");

        let mut dismissed = warning.clone();
        dismissed.status = UpdateStatus::Dismissed;
        assert!(!alert_active(&dismissed, AT_10));

        let held = alert_card(&alerts[1], AT_10, OFFSET, true);
        assert!(!alert_active(&held, AT_10), "held for quiet hours");

        let news = digest_card("other", "News story here", "body text", AT_10);
        assert!(!alert_active(&news, AT_10), "not a weather alert");
    }

    #[test]
    fn geocode_ipwho_and_profile_query() {
        let geo = parse_geocode(
            r#"{"results":[{"name":"River City","admin1":"Texas","country_code":"us","latitude":30.27,"longitude":-97.74}]}"#,
        )
        .expect("geo");
        assert_eq!(geo.label, "River City, Texas");
        assert_eq!(geo.country_code, "US");
        let ip = parse_ipwho(
            r#"{"success":true,"city":"River City","region":"Texas","country_code":"US","latitude":30.2,"longitude":-97.7}"#,
        )
        .expect("ip");
        assert_eq!(ip.label, "River City, Texas");
        assert_eq!(
            location_query_from_profile("Lives in River City\nInterests: Rust"),
            Some("River City".into())
        );
        assert_eq!(location_query_from_profile("Interests: Rust"), None);
        assert!(parse_alerts("not json").is_empty());
        assert!(parse_forecast("{}").is_none());
        assert_eq!(
            UNSET_NOTE,
            "Add a location in Personal → Locations to get the daily forecast."
        );
    }

    #[test]
    fn pulse_weather_search_hits_and_personal_migration() {
        let hits = crate::personal_locations::parse_hits(
            r#"{"results":[
              {"name":"River City","admin1":"Texas","country":"United States","country_code":"US","latitude":30.27,"longitude":-97.74,"timezone":"America/Chicago"},
              {"name":"Lake Town","admin1":"Texas","country":"United States","country_code":"US","latitude":31.0,"longitude":-97.0,"timezone":"America/Chicago"}
            ]}"#,
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].timezone, "America/Chicago");
        let mut file = crate::personal_locations::LocationsFile::default();
        let place = Place {
            label: "River City, Texas".into(),
            lat: 30.27,
            lon: -97.74,
            country_code: "US".into(),
        };
        assert!(crate::personal_locations::migrate_from_place(
            &mut file,
            Some(&place)
        ));
        assert_eq!(file.active_place().unwrap().lat, 30.27);
        crate::personal_locations::add_location(&mut file, &hits[1], "Work");
        crate::personal_locations::set_active(
            &mut file,
            &crate::personal_locations::location_id(30.27, -97.74),
        )
        .expect("switch");
        crate::personal_locations::remove_location(
            &mut file,
            &crate::personal_locations::location_id(31.0, -97.0),
        )
        .expect("remove");
        assert_eq!(file.locations.len(), 1);
        assert_eq!(file.locations[0].city, "River City");
    }
}
