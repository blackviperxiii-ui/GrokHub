//! Settings → Personality (shell parity): Nyx, the one voice every chat speaks
//! in. Her fixed core ships with the build; how she talks grows in `SOUL.md`.
//! A personality sets tone only; the safety rules in the stable prompt win.
//! Custom files an older build left in `{config}/personalities/` stay on disk,
//! unread.

use nyx_agent::voice_session::VoiceConfig;
use nyx_core::personality::{self, Emoji, Heat, Personality, Verbosity};
use serde::Serialize;

use crate::settings::ShellSettings;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub description: String,
    /// A reply to "my build failed" in this voice.
    pub sample: String,
    pub tone_rules: String,
    pub emoji: Emoji,
    pub verbosity: Verbosity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// Nyx alone.
    pub presets: Vec<Preset>,
    /// Nyx's id.
    pub current: String,
    /// Always empty: no custom files are read. Kept for the Settings page
    /// until it shows Nyx alone.
    pub problems: Vec<String>,
    /// Adults-only personalities: on only once the 18+ check was answered yes.
    pub explicit: bool,
    /// The switch was turned on before the 18+ check: nothing changed, and the
    /// page asks the check first.
    pub age_check: bool,
    /// Settings → Personality → Heat, shown while `explicit` is on.
    pub heat: Heat,
    /// Settings → Personality → Dynamic chat. Nyx never hands a chat to
    /// another voice, so it changes nothing; kept for the Settings page until
    /// it drops the switch.
    pub dynamic_chat: bool,
}

fn preset(p: Personality) -> Preset {
    Preset {
        id: p.id,
        name: p.name,
        description: p.description,
        sample: p.sample,
        tone_rules: p.tone_rules,
        emoji: p.emoji,
        verbosity: p.verbosity,
    }
}

pub fn load(settings: &ShellSettings) -> Page {
    Page {
        presets: vec![preset(personality::nyx())],
        current: personality::DEFAULT_ID.to_string(),
        problems: Vec::new(),
        explicit: settings.adults_on(),
        age_check: false,
        heat: settings.quip_heat,
        dynamic_chat: settings.dynamic_chat,
    }
}

/// The xAI voice spoken replies use: Nyx's voice hint when it names a voice
/// xAI has, else the default voice (as the cabin picks it).
pub fn speech_voice() -> &'static str {
    nyx_core::tts_voice(personality::nyx().voice_hint.as_deref())
}

/// The block a chat's system prompt carries for Nyx. With 18+ on she jokes
/// at the chosen heat. This block sits in the cached static prefix.
/// The safety closer comes after the volatile suffix (`agent::volatile_tail`).
pub fn voice(settings: &ShellSettings) -> String {
    personality::nyx().prompt_block_for(settings.adult_heat())
}

/// A chat's voice settings for the agent's per-turn voice notes: Nyx and the
/// heat.
pub fn voice_config(settings: &ShellSettings, utc_offset_min: i32) -> VoiceConfig {
    VoiceConfig {
        home: personality::nyx(),
        adult: settings.adult_heat(),
        utc_offset_min,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings with adults-only on (and the 18+ check answered) or off.
    fn with(adults: bool) -> ShellSettings {
        ShellSettings {
            explicit_personalities: adults,
            adult_confirmed: adults,
            ..ShellSettings::default()
        }
    }

    #[test]
    fn the_page_lists_nyx_alone_as_current() {
        for adults in [false, true] {
            let page = load(&with(adults));
            let ids: Vec<&str> = page.presets.iter().map(|p| p.id.as_str()).collect();
            assert_eq!(ids, ["nyx"]);
            assert_eq!(page.current, "nyx");
            assert!(page.problems.is_empty());
            assert_eq!(page.explicit, adults);
        }
    }

    #[test]
    fn a_legacy_pick_still_speaks_as_nyx() {
        let legacy = ShellSettings {
            personality: "pirate".into(),
            ..with(false)
        };
        let nyx = voice(&with(false));
        assert!(nyx.starts_with("Personality: Nyx. "), "{nyx}");
        assert!(nyx.contains("not sycophantic"));
        assert_eq!(voice(&legacy), nyx);
        // The closer rides once, at the end of the whole tail (agent.rs).
        assert!(!nyx.contains(nyx_core::talk::VOLATILE_SAFETY_CLOSER));
        assert_eq!(voice_config(&legacy, 0).home.id, "nyx");
    }

    #[test]
    fn nyx_jokes_at_the_heat_only_with_18_plus_on() {
        let at = |heat: Heat, adults: bool, confirmed: bool| {
            voice(&ShellSettings {
                explicit_personalities: adults,
                adult_confirmed: confirmed,
                quip_heat: heat,
                ..ShellSettings::default()
            })
        };
        let plain = personality::nyx().prompt_block();
        // Off, or on without the 18+ check, is the plain block at any heat.
        assert_eq!(at(Heat::Filthy, false, false), plain);
        assert_eq!(at(Heat::Filthy, false, true), plain);
        assert_eq!(at(Heat::Filthy, true, false), plain);
        assert!(!plain.contains(personality::ADULT_HUMOR));
        let spicy = at(Heat::Spicy, true, true);
        assert!(spicy.contains(personality::ADULT_HUMOR), "{spicy}");
        assert!(spicy.contains(Heat::Spicy.line()), "{spicy}");
        assert!(!spicy.contains(Heat::Filthy.line()), "{spicy}");
        let session = voice_config(&with(true), -360);
        assert_eq!(session.adult, Some(Heat::Cheeky));
        assert_eq!(session.utc_offset_min, -360);
        assert_eq!(voice_config(&with(false), 0).adult, None);
    }

    #[test]
    fn the_page_carries_the_heat_and_dynamic_chat() {
        let page = load(&with(false));
        assert!(!page.age_check);
        assert_eq!(page.heat, Heat::Cheeky);
        let json = serde_json::to_value(&page).unwrap();
        assert_eq!(json["ageCheck"], false);
        assert_eq!(json["heat"], "cheeky");
        assert_eq!(json["current"], "nyx");
        assert_eq!(json["problems"], serde_json::json!([]));
        assert_eq!(
            json["presets"][0]["toneRules"],
            personality::nyx().tone_rules
        );
        assert_eq!(json["presets"][0]["emoji"], "light");
        // On without the 18+ check stays off on the page.
        let unconfirmed = ShellSettings {
            explicit_personalities: true,
            ..ShellSettings::default()
        };
        assert!(!load(&unconfirmed).explicit);
    }
}
