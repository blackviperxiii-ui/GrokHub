//! Creative Moments: the user's choices, limits and picture ideas for
//! occasional background images. Ideas come from a fixed list of cheerful
//! scenes, so the words of a conversation never leave the computer.

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "creative-moments.json";
pub const CLOUD_MODEL: &str = crate::imagine::FALLBACK_IMAGINE_MODEL;
/// Price reserved for one `grok-imagine-image` picture.
pub const CLOUD_CENTS: u32 = 2;
pub const HOUR_MS: u64 = 60 * 60 * 1000;
pub const DAY_MS: u64 = 24 * HOUR_MS;
/// Least time between two delivered pictures.
pub const BETWEEN_MS: u64 = 6 * HOUR_MS;
/// Wait after an attempt that delivered nothing.
pub const RETRY_MS: u64 = HOUR_MS;
pub const DAILY_PICTURES: u32 = 2;
pub const DAILY_ATTEMPTS: u32 = 4;
pub const SNOOZE_MS: u64 = DAY_MS;
/// Marks a saved Creative Moments message; the next line is the picture path.
pub const MARKER: &str = "CREATIVE_MOMENT: ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Charge {
    pub day: String,
    pub cents: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct State {
    pub enabled: bool,
    pub cloud: bool,
    pub snoozed_until: u64,
    /// Changes whenever the user changes a control, ending any run in flight.
    pub revision: u64,
    pub daily_cap_cents: u32,
    pub monthly_cap_cents: u32,
    pub charges: Vec<Charge>,
    pub day: String,
    pub delivered_today: u32,
    pub attempts_today: u32,
    pub last_delivered_ms: u64,
    pub last_attempt_ms: u64,
    pub recent_topics: Vec<String>,
    pub latest: Option<Delivered>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivered {
    pub conversation_id: String,
    pub picture: String,
    pub caption: String,
    pub at_ms: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            enabled: false,
            cloud: false,
            snoozed_until: 0,
            revision: 0,
            daily_cap_cents: 4,
            monthly_cap_cents: 40,
            charges: Vec::new(),
            day: String::new(),
            delivered_today: 0,
            attempts_today: 0,
            last_delivered_ms: 0,
            last_attempt_ms: 0,
            recent_topics: Vec::new(),
            latest: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Enable,
    Mute,
    Snooze,
    Resume,
    CloudOn,
    CloudOff,
}

fn month(day: &str) -> &str {
    day.get(..7).unwrap_or(day)
}

impl State {
    pub fn apply(&mut self, action: Action, now: u64) {
        match action {
            Action::Enable => {
                self.enabled = true;
                self.snoozed_until = 0;
            }
            Action::Mute => {
                self.enabled = false;
                self.snoozed_until = 0;
            }
            Action::Snooze => self.snoozed_until = now.saturating_add(SNOOZE_MS),
            Action::Resume => self.snoozed_until = 0,
            Action::CloudOn => self.cloud = true,
            Action::CloudOff => self.cloud = false,
        }
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn active(&self, now: u64) -> bool {
        self.enabled && now >= self.snoozed_until
    }

    /// The run that started under `revision` may go on.
    pub fn still_allowed(&self, revision: u64, now: u64) -> bool {
        self.active(now) && self.revision == revision
    }

    fn today(&self, day: &str) -> bool {
        // A clock or time zone that moves backwards keeps the later day's counts.
        !self.day.is_empty() && day <= self.day.as_str()
    }

    /// Why no picture should start now, from the user's choices and limits.
    pub fn hold(&self, now: u64, day: &str) -> Option<&'static str> {
        if !self.enabled {
            return Some("Creative Moments is off");
        }
        if now < self.snoozed_until {
            return Some("Creative Moments is snoozed");
        }
        if self.today(day) {
            if self.delivered_today >= DAILY_PICTURES {
                return Some("today's pictures are done");
            }
            if self.attempts_today >= DAILY_ATTEMPTS {
                return Some("today's attempts are used");
            }
        }
        if self.last_delivered_ms > 0 && now.saturating_sub(self.last_delivered_ms) < BETWEEN_MS {
            return Some("a picture was shared recently");
        }
        if self.last_attempt_ms > 0 && now.saturating_sub(self.last_attempt_ms) < RETRY_MS {
            return Some("waiting before another attempt");
        }
        None
    }

    pub fn start_attempt(&mut self, now: u64, day: &str) {
        if !self.today(day) {
            self.day = day.to_string();
            self.delivered_today = 0;
            self.attempts_today = 0;
        }
        self.attempts_today = self.attempts_today.saturating_add(1);
        self.last_attempt_ms = now;
    }

    /// Count a picture on the day it was shared, even if making it began the
    /// day before.
    pub fn delivered(&mut self, topic: &str, delivered: Delivered, day: &str) {
        if !self.today(day) {
            self.day = day.to_string();
            self.delivered_today = 0;
            self.attempts_today = 1;
        }
        self.delivered_today = self.delivered_today.saturating_add(1);
        self.last_delivered_ms = delivered.at_ms;
        self.recent_topics.retain(|t| t != topic);
        self.recent_topics.insert(0, topic.to_string());
        self.recent_topics.truncate(4);
        self.latest = Some(delivered);
    }

    /// Spending on `day`. Charges dated later (the clock moved back) still count.
    pub fn spent_day(&self, day: &str) -> u32 {
        self.charges
            .iter()
            .filter(|c| c.day.as_str() >= day)
            .fold(0u32, |sum, c| sum.saturating_add(c.cents))
    }

    pub fn spent_month(&self, day: &str) -> u32 {
        self.charges
            .iter()
            .filter(|c| month(&c.day) >= month(day))
            .fold(0u32, |sum, c| sum.saturating_add(c.cents))
    }

    pub fn cloud_allowed(&self, day: &str) -> bool {
        self.enabled
            && self.cloud
            && self.spent_day(day).saturating_add(CLOUD_CENTS) <= self.daily_cap_cents
            && self.spent_month(day).saturating_add(CLOUD_CENTS) <= self.monthly_cap_cents
    }

    /// Reserve the price before the request. It stays counted if the request
    /// fails, because the provider may still have charged for it.
    pub fn reserve_cloud(&mut self, revision: u64, now: u64, day: &str) -> Result<(), String> {
        if !self.still_allowed(revision, now) {
            return Err("Creative Moments stopped".into());
        }
        if !self.cloud_allowed(day) {
            return Err("cloud pictures are off or at their spending limit".into());
        }
        self.charges.retain(|c| month(&c.day) >= month(day));
        self.charges.push(Charge {
            day: day.to_string(),
            cents: CLOUD_CENTS,
        });
        Ok(())
    }
}

/// Where an idea came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Chat,
    Game,
    Interest,
}

#[derive(Debug, Clone)]
pub struct Inspiration {
    pub source: Source,
    pub text: String,
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Idea {
    pub topic: &'static str,
    pub prompt: String,
    pub caption: String,
    pub conversation_id: Option<String>,
}

struct Scene {
    topic: &'static str,
    words: &'static [&'static str],
    scene: &'static str,
    caption: &'static str,
}

const SCENES: &[Scene] = &[
    Scene {
        topic: "hangout",
        words: &["hangout", "hang out", "hanging out", "friends", "party", "picnic", "movie night"],
        scene: "a cozy rooftop picnic at sunset with colorful cushions, string lights and a bowl of strawberries",
        caption: "I made you a little picture of a cozy hangout.",
    },
    Scene {
        topic: "games",
        words: &[
            "game", "games", "gaming", "gamed", "minecraft", "zelda", "chess", "cs2", "fortnite",
            "valorant", "league", "dota", "match", "arcade", "puzzle", "board game", "rpg",
        ],
        scene: "a whimsical floating island game world with a tiny castle, glowing crystals and a rainbow bridge",
        caption: "A little game world, inspired by your recent games.",
    },
    Scene {
        topic: "music",
        words: &["music", "song", "songs", "guitar", "piano", "concert", "singing", "jazz", "drums"],
        scene: "a cheerful forest band of small animals playing music under golden evening light",
        caption: "Here's a little concert I pictured for you.",
    },
    Scene {
        topic: "cooking",
        words: &["cooking", "cook", "baking", "bake", "recipe", "dinner", "pizza", "coffee", "tea", "breakfast"],
        scene: "a warm sunlit kitchen with fresh bread, a teapot and flowers on a wooden table",
        caption: "Something warm and cozy for your day.",
    },
    Scene {
        topic: "outdoors",
        words: &["hiking", "hike", "camping", "garden", "gardening", "nature", "fishing", "beach", "mountain", "mountains", "park", "walking"],
        scene: "a peaceful mountain meadow filled with wildflowers beside a small blue tent",
        caption: "A quiet view of the outdoors, just for you.",
    },
    Scene {
        topic: "pets",
        words: &["cat", "cats", "kitten", "dog", "dogs", "puppy", "pet", "pets", "bird", "birds"],
        scene: "a fluffy cat and a happy puppy sitting together on a sunny windowsill among plants",
        caption: "Two friendly companions to brighten your day.",
    },
    Scene {
        topic: "space",
        words: &["space", "stars", "astronomy", "planet", "planets", "rocket", "galaxy", "moon"],
        scene: "a tiny observatory on a hill beneath a colorful galaxy and a ringed planet",
        caption: "I thought you might enjoy a little trip among the stars.",
    },
    Scene {
        topic: "art",
        words: &["art", "drawing", "painting", "photography", "sketch", "design", "craft", "knitting", "printing"],
        scene: "a bright artist's studio with colorful paints, paper lanterns and a window full of sunflowers",
        caption: "A colorful studio scene, made with your creative side in mind.",
    },
    Scene {
        topic: "reading",
        words: &["book", "books", "reading", "novel", "story", "stories", "writing", "library"],
        scene: "a magical treehouse library with floating books and tiny glowing fireflies",
        caption: "A little storybook scene for you to enjoy.",
    },
    Scene {
        topic: "sports",
        words: &["running", "soccer", "football", "basketball", "cycling", "bike", "tennis", "swimming", "workout"],
        scene: "a sunny lakeside path with a bright bicycle, autumn trees and a clear blue sky",
        caption: "A sunny scene to keep your energy up.",
    },
    Scene {
        topic: "travel",
        words: &["travel", "trip", "vacation", "train", "flight", "city", "explore", "exploring"],
        scene: "a charming little train crossing a green valley toward a village by the sea",
        caption: "A small adventure for you to look at.",
    },
    Scene {
        topic: "coding",
        words: &["code", "coding", "programming", "rust", "python", "project", "robot", "computer"],
        scene: "a friendly round robot tending a rooftop garden in a bright futuristic town",
        caption: "A friendly little robot, inspired by what you've been building.",
    },
];

const SENSITIVE: &[&str] = &[
    "suicide",
    "kill",
    "killed",
    "death",
    "died",
    "funeral",
    "cancer",
    "abuse",
    "naked",
    "nude",
    "sex",
    "porn",
    "blood",
    "gore",
    "violence",
    "depressed",
    "depression",
    "password",
];

fn normalized(text: &str) -> String {
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    format!(" {} ", words.join(" "))
}

fn has(text: &str, word: &str) -> bool {
    text.contains(&format!(" {word} "))
}

/// The first suitable idea, preferring topics not shared recently.
/// `muted` holds interests the user asked not to hear about.
pub fn choose(sources: &[Inspiration], recent: &[String], muted: &[String]) -> Option<Idea> {
    let muted: Vec<String> = muted.iter().map(|m| normalized(m)).collect();
    let mut fallback = None;
    for src in sources {
        let text = normalized(&src.text);
        if SENSITIVE.iter().any(|w| has(&text, w))
            || crate::adult_guard::check(&src.text) != crate::adult_guard::Risk::Clean
        {
            continue;
        }
        for scene in SCENES {
            let matched = scene.words.iter().any(|w| has(&text, w))
                || (src.source == Source::Game && scene.topic == "games");
            if !matched {
                continue;
            }
            let is_muted = muted
                .iter()
                .any(|m| m.trim() == scene.topic || scene.words.iter().any(|w| has(m, w)));
            if is_muted {
                continue;
            }
            let idea = Idea {
                topic: scene.topic,
                prompt: format!(
                    "A cheerful, detailed digital painting of {}. Warm colors, peaceful and friendly, suitable for all ages.",
                    scene.scene
                ),
                caption: scene.caption.to_string(),
                conversation_id: src.conversation_id.clone(),
            };
            if !recent.iter().any(|r| r == scene.topic) {
                return Some(idea);
            }
            if fallback.is_none() {
                fallback = Some(idea);
            }
        }
    }
    fallback
}

/// The saved assistant message: caption, then the picture.
pub fn message(caption: &str, picture: &str) -> String {
    format!("{caption}\n\n{MARKER}{picture}")
}

/// Caption and picture path of a saved Creative Moments message.
pub fn parse_message(text: &str) -> Option<(&str, &str)> {
    let (caption, picture) = text.rsplit_once("\n\nCREATIVE_MOMENT: ")?;
    let picture = picture.trim();
    if caption.trim().is_empty() || picture.is_empty() || picture.contains('\n') {
        return None;
    }
    Some((caption, picture))
}

#[cfg(test)]
#[path = "creative_moments_tests.rs"]
mod tests;
