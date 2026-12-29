//! The free models OpenRouter offers right now, and the order "Free —
//! automatic" tries them in. Everything here is pure: [`read`] is handed the
//! wire, and it asks OpenRouter only for metadata, never for an answer.
//!
//! - [`read`] keeps the `:free` ids that answer in text, checks each one's
//!   endpoints and drops what can't answer for free.
//! - [`chain`] picks from that list the models a step may use, by what the
//!   step needs and what the person's privacy settings allow.
//!
//! The order is `free_chain` in `data/model_profiles.toml`; a user's
//! `profile_overrides.toml` may name its own.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::builtin;
use super::discover::{utility_model, OPENROUTER_FREE_ROUTER};
use super::store::{models_dir, read_json, write_json};

pub const ROSTER_FILE: &str = "openrouter_free_roster.json";
/// A list older than this is read again.
pub const ROSTER_MAX_AGE_MS: u64 = 4 * 60 * 60 * 1000;

/// How a listed model stands with OpenRouter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// A free endpoint answers.
    #[default]
    Ok,
    /// Its endpoints couldn't be read this time, so nothing speaks against it.
    Unchecked,
    /// OpenRouter reports every free endpoint as struggling.
    Degraded,
    /// A `~` name that moves to a newer model without notice.
    Alias,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeModel {
    /// OpenRouter's own id, `:free` included.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub context: Option<u64>,
    #[serde(default)]
    pub tools: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub structured: bool,
    #[serde(default)]
    pub standing: Standing,
}

/// The last list OpenRouter gave, and when.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeRoster {
    pub fetched_ms: u64,
    pub models: Vec<FreeModel>,
}

impl FreeRoster {
    pub fn get(&self, id: &str) -> Option<&FreeModel> {
        self.models.iter().find(|m| m.id == id)
    }

    /// Never read (a [`bundled`] list), too old, or from a clock that was ahead.
    pub fn stale(&self, now_ms: u64) -> bool {
        now_ms < self.fetched_ms || now_ms - self.fetched_ms >= ROSTER_MAX_AGE_MS
    }
}

pub fn roster_path(config_dir: &Path) -> PathBuf {
    models_dir(config_dir).join(ROSTER_FILE)
}

pub fn save(config_dir: &Path, roster: &FreeRoster) -> Result<(), String> {
    write_json(&roster_path(config_dir), roster)
}

/// The saved list, or what ships with the app until the first one arrives.
pub fn load(config_dir: &Path) -> FreeRoster {
    read_json(&roster_path(config_dir))
        .filter(|r: &FreeRoster| !r.models.is_empty())
        .unwrap_or_else(bundled)
}

/// The chain's models as the bundled profiles describe them.
fn bundled() -> FreeRoster {
    let models = builtin::free_chain()
        .into_iter()
        .filter_map(|id| {
            if id == OPENROUTER_FREE_ROUTER {
                return Some(router());
            }
            let p = builtin::exact(&id)?;
            Some(FreeModel {
                name: p.name.unwrap_or_else(|| id.clone()),
                context: p.context,
                tools: p.tools == Some(true),
                vision: p.input.is_some_and(|i| i.iter().any(|x| x == "image")),
                structured: p.structured == Some(true),
                standing: Standing::Unchecked,
                id,
            })
        })
        .collect();
    FreeRoster {
        fetched_ms: 0,
        models,
    }
}

/// OpenRouter's router over its free models. It picks one that takes what
/// the request sends.
fn router() -> FreeModel {
    FreeModel {
        id: OPENROUTER_FREE_ROUTER.into(),
        name: "Free Models Router".into(),
        context: None,
        tools: true,
        vision: true,
        structured: true,
        standing: Standing::Ok,
    }
}

// ---- Reading OpenRouter -------------------------------------------------------

/// Whether OpenRouter bills nothing for wire model `id`: the free router, or
/// a `:free` variant named whole. A price of zero on any other id is not a
/// promise, and a suffix after `:free` is another variant.
pub fn is_free_wire(id: &str) -> bool {
    id == OPENROUTER_FREE_ROUTER
        || id
            .strip_suffix(":free")
            .is_some_and(|base| base.contains('/') && !base.contains(':'))
}

fn has(list: &Value, word: &str) -> bool {
    list.as_array()
        .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(word)))
}

/// One `GET /models` row as a free chat model. `today` is `YYYY-MM-DD`.
fn free_row(row: &Value, today: &str) -> Option<FreeModel> {
    let id = row["id"].as_str()?.trim();
    if !is_free_wire(id) || utility_model(id) {
        return None;
    }
    let arch = &row["architecture"];
    if !has(&arch["output_modalities"], "text") && id != OPENROUTER_FREE_ROUTER {
        return None;
    }
    if row["expiration_date"].as_str().is_some_and(|d| d <= today) {
        return None;
    }
    let takes = &row["supported_parameters"];
    Some(FreeModel {
        id: id.to_string(),
        name: row["name"].as_str().unwrap_or(id).trim().to_string(),
        context: row["context_length"].as_u64(),
        tools: has(takes, "tools"),
        vision: has(&arch["input_modalities"], "image"),
        structured: has(takes, "structured_outputs") || has(takes, "response_format"),
        standing: if id.starts_with('~') {
            Standing::Alias
        } else {
            Standing::Ok
        },
    })
}

fn free_price(pricing: &Value) -> bool {
    pricing.as_object().is_some_and(|p| {
        p.contains_key("prompt")
            && p.contains_key("completion")
            && p.values().all(|v| match v {
                Value::String(s) => s.trim().parse::<f64>().is_ok_and(|n| n == 0.0),
                Value::Number(n) => n.as_f64() == Some(0.0),
                _ => true,
            })
    })
}

/// An endpoint that answered nothing lately. No figure says nothing.
fn down(endpoint: &Value) -> bool {
    ["uptime_last_30m", "uptime_last_1d"]
        .iter()
        .find_map(|k| endpoint[*k].as_f64())
        == Some(0.0)
}

/// What `GET /models/<id>/endpoints` says about `id`: `Ok(None)` when no
/// endpoint can answer it for free, `Err` when the answer says nothing.
fn standing_of(id: &str, status: u16, body: &str) -> Result<Option<Standing>, String> {
    if status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    let v: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let all = v["data"]["endpoints"]
        .as_array()
        .ok_or("no endpoint list")?;
    let usable: Vec<&Value> = all
        .iter()
        .filter(|e| e["model_id"].as_str().is_none_or(|m| m == id))
        .filter(|e| free_price(&e["pricing"]) && !down(e))
        .collect();
    Ok(if usable.is_empty() {
        None
    } else if usable
        .iter()
        .any(|e| e["status"].as_i64().unwrap_or(0) >= 0)
    {
        Some(Standing::Ok)
    } else {
        Some(Standing::Degraded)
    })
}

/// Reads one address under OpenRouter's base: the status and the body.
type Get<'a> = &'a dyn Fn(&str) -> Result<(u16, String), String>;

/// Read the list with `get` (a path under the API root, answered with a
/// status and a body). Returns the list and the `/models` body it came from.
/// An answer with no free model in it is an error, so the caller keeps the
/// list it has; a model whose endpoints can't be read keeps `old`'s standing.
pub fn read(get: Get<'_>, old: &FreeRoster, now_ms: u64) -> Result<(FreeRoster, String), String> {
    let (status, body) = get("/models")?;
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let today = super::quota::utc_day_key(now_ms);
    let listed: Vec<FreeModel> = v["data"]
        .as_array()
        .ok_or("no model list")?
        .iter()
        .filter_map(|row| free_row(row, &today))
        .collect();
    if listed.is_empty() {
        return Err("no free models in the list".into());
    }
    let mut models = Vec::with_capacity(listed.len());
    for mut m in listed {
        if m.id != OPENROUTER_FREE_ROUTER && m.standing != Standing::Alias {
            // The whole id, `:free` included: without it this is the paid model.
            let answer = get(&format!("/models/{}/endpoints", m.id));
            match answer.and_then(|(status, body)| standing_of(&m.id, status, &body)) {
                Ok(Some(standing)) => m.standing = standing,
                Ok(None) => continue,
                Err(_) => {
                    m.standing = old.get(&m.id).map_or(Standing::Unchecked, |o| o.standing);
                }
            }
        }
        models.push(m);
    }
    Ok((
        FreeRoster {
            fetched_ms: now_ms,
            models,
        },
        body,
    ))
}

// ---- Privacy ------------------------------------------------------------------

/// What may happen to a prompt sent to a free model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Privacy {
    /// Providers that keep prompts, and don't train on them, may be used.
    pub retain: bool,
    /// Providers that train on prompts may be used.
    pub train: bool,
    /// The OpenRouter account itself keeps training providers out.
    pub account_blocks_training: bool,
}

impl Privacy {
    /// `training_disabled` is the account's `free_model_training_disabled`
    /// (`None`: not read yet), `data` the app's data policy ("", "zdr" or
    /// "allow") and `retain` the "Allow free models that retain" switch.
    pub fn new(training_disabled: Option<bool>, data: &str, retain: bool) -> Self {
        let account_blocks_training = training_disabled == Some(true);
        let retain = data == "allow" || (data.is_empty() && retain);
        Self {
            retain,
            train: retain
                && !account_blocks_training
                && (data == "allow" || training_disabled == Some(false)),
            account_blocks_training,
        }
    }

    /// Whether `id` may be sent a prompt. What nobody has stated counts as
    /// training. The free router is always fine: it goes out under
    /// [`Self::collects`], and OpenRouter picks within that.
    pub fn allows(&self, id: &str) -> bool {
        if id == OPENROUTER_FREE_ROUTER {
            return true;
        }
        let (trains, retains) = data_use(id);
        if trains == Some(false) {
            self.retain || retains != Some(true)
        } else {
            self.train
        }
    }

    /// Whether a request for `id` must let OpenRouter use providers that
    /// keep prompts (`provider.data_collection`: `allow`, else `deny`).
    pub fn collects(&self, id: &str) -> bool {
        if id == OPENROUTER_FREE_ROUTER {
            return self.train || (self.retain && self.account_blocks_training);
        }
        self.retain
    }
}

/// `(trains on prompts, keeps prompts)` for a free model, as far as stated.
pub fn data_use(id: &str) -> (Option<bool>, Option<bool>) {
    builtin::exact(id).map_or((None, None), |p| (p.trains, p.retains))
}

// ---- The chain ----------------------------------------------------------------

/// What a step needs from the model that takes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Need {
    pub tools: bool,
    pub vision: bool,
    pub structured: bool,
    pub ctx_tokens: u64,
}

impl Need {
    pub fn fits(&self, m: &FreeModel) -> bool {
        (!self.tools || m.tools)
            && (!self.vision || m.vision)
            && (!self.structured || m.structured)
            && m.context.is_none_or(|c| self.ctx_tokens <= c)
    }
}

/// The free models a step may use, first to last: `pick` when the person
/// chose one and it can take the step, then the healthy models of the
/// default order, then OpenRouter's own free router.
pub fn chain(
    roster: &FreeRoster,
    privacy: &Privacy,
    need: &Need,
    pick: Option<&str>,
) -> Vec<String> {
    let usable = |id: &str| {
        roster
            .get(id)
            .is_some_and(|m| need.fits(m) && privacy.allows(id))
    };
    let healthy = |id: &str| {
        roster
            .get(id)
            .is_some_and(|m| matches!(m.standing, Standing::Ok | Standing::Unchecked))
    };
    let order = builtin::free_chain();
    let mut out: Vec<String> = Vec::new();
    let picked = pick.filter(|id| usable(id)).map(str::to_string);
    let rest = order
        .into_iter()
        .filter(|id| id != OPENROUTER_FREE_ROUTER && usable(id) && healthy(id));
    let last = Some(OPENROUTER_FREE_ROUTER.to_string()).filter(|id| usable(id));
    for id in picked.into_iter().chain(rest).chain(last) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

#[cfg(test)]
#[path = "free_roster_tests.rs"]
mod tests;
