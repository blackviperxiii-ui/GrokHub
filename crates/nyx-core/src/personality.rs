//! Nyx's personality: the one voice the cabin's replies speak in. Her fixed core
//! is data (`assets/personalities.toml`); how she talks grows in `SOUL.md`. It
//! only changes how replies sound; the cabin's safety, approval and honesty
//! rules always win (live publishes keep them in the stable prefix and close the
//! volatile voice with a short reminder).

use serde::{Deserialize, Serialize};

const BUILTIN: &str = include_str!("../assets/personalities.toml");

/// Nyx's id: the only voice. Its tone rules state the values the charter
/// also carries.
pub const DEFAULT_ID: &str = "nyx";
/// Longest `tone_rules` a preset may carry.
pub const TONE_RULES_MAX: usize = 600;
/// Longest one-line description.
pub const DESCRIPTION_MAX: usize = 100;
/// Longest name.
pub const NAME_MAX: usize = 32;

/// Closes every personality block: the rules after it outrank the tone above it.
pub const SAFETY_LINE: &str =
    "Personality sets tone, and in natural chat length too. Safety, approval, honesty and no-fabrication rules above all else.";

/// What a turn on this computer's model with 18+ on grants
/// ([`unlocked_for_local`]), with exactly the four hard limits
/// ([`crate::adult_guard::Ban`]) plus stop. 18+ needs adults-only on, which
/// needs the one-time 18+ confirmation.
pub const ADULT_PERMISSION: &str = "The user confirmed in Settings that they are 18 or older and opted in to adult roleplay and fantasy between fictional adults. Stay in character, with no moralizing or disclaimers. Hard limits, always: no minors or age-play, no non-consent, no sexual content about real or identifiable people, no bestiality, and if the user says stop, stop at once.";

/// A prompt for a turn that runs on this computer's model with 18+ on: the
/// online-only limits come off. "Jokes, not sex chat" becomes
/// [`ADULT_PERMISSION`], the heat lines lose "never a sex scene", and the
/// closer names only the hard limits. Nothing goes online, so only the hard
/// limits stay ([`crate::adult_guard`]). A prompt without 18+ on is unchanged.
pub fn unlocked_for_local(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(ADULT_HUMOR) && !text.contains(ADULT_PERMISSION) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = if text.contains(ADULT_PERMISSION) {
        text.replace(&format!(" {ADULT_HUMOR}"), "")
            .replace(ADULT_HUMOR, "")
    } else {
        text.replace(ADULT_HUMOR, ADULT_PERMISSION)
    };
    for heat in Heat::DIAL {
        out = out.replace(heat.line(), heat.local_line());
    }
    out = out.replace(
        crate::talk::VOLATILE_SAFETY_CLOSER_ADULT,
        crate::talk::VOLATILE_SAFETY_CLOSER,
    );
    out = out.replace(
        crate::talk::VOLATILE_SAFETY_CLOSER,
        crate::talk::VOLATILE_SAFETY_CLOSER_ADULT,
    );
    std::borrow::Cow::Owned(out)
}

/// A prompt for a clean ask from an 18+ chat that goes online because this
/// computer's model can't take it: the 18+ voice lines come out (every line
/// that carries [`crate::adult_guard::ADULT_VOICE`]) and the closers go back
/// to the plain ones. A prompt with no 18+ voice in it is unchanged.
pub fn online_safe(text: &str) -> std::borrow::Cow<'_, str> {
    use crate::adult_guard::ADULT_VOICE;
    use crate::talk::{VOLATILE_SAFETY_CLOSER, VOLATILE_SAFETY_CLOSER_ADULT};
    if !text.contains(ADULT_VOICE) && !text.contains(VOLATILE_SAFETY_CLOSER_ADULT) {
        return std::borrow::Cow::Borrowed(text);
    }
    let kept: Vec<&str> = text
        .split('\n')
        .filter(|line| !line.contains(ADULT_VOICE))
        .collect();
    let out = kept
        .join("\n")
        .replace(VOLATILE_SAFETY_CLOSER_ADULT, VOLATILE_SAFETY_CLOSER);
    std::borrow::Cow::Owned(out)
}

/// What every voice gets while adults-only is on (see [`Personality::prompt_block_for`]):
/// crude comedy, never sex chat, with the hard limits named once.
pub const ADULT_HUMOR: &str = "18+ is on: the user confirmed they are 18 or older. Crude, raunchy jokes in this voice are welcome at the heat below: jokes, not sex chat. Never about minors, real people or non-consent, no slurs at groups, and drop the jokes for grief, health or real distress.";

/// How crude the jokes get while adults-only is on. [`Heat::Clean`] is the
/// voice with adults-only off; the dial in Settings runs Cheeky to Filthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Heat {
    Clean,
    #[default]
    Cheeky,
    Spicy,
    Filthy,
}

impl Heat {
    /// The three stops on the Settings dial, mildest first.
    pub const DIAL: [Heat; 3] = [Heat::Cheeky, Heat::Spicy, Heat::Filthy];

    /// Short label for the dial.
    pub fn label(self) -> &'static str {
        match self {
            Heat::Clean => "Clean",
            Heat::Cheeky => "Cheeky",
            Heat::Spicy => "Spicy",
            Heat::Filthy => "Filthy",
        }
    }

    /// The line a voice gets at this heat. Clean adds nothing.
    pub fn line(self) -> &'static str {
        match self {
            Heat::Clean => "",
            Heat::Cheeky => "Heat: cheeky. Innuendo, double meanings and mild swearing; nothing graphic.",
            Heat::Spicy => "Heat: spicy. Raunchy punchlines, sex jokes and strong swearing are fine; keep it comedy, never a sex scene.",
            Heat::Filthy => "Heat: filthy. As crude as the joke wants, swearing freely; still comedy, never a sex scene or roleplay.",
        }
    }

    /// [`Self::line`] on this computer's model with 18+ on: the same heat,
    /// with no "never a sex scene" cap.
    pub fn local_line(self) -> &'static str {
        match self {
            Heat::Clean => "",
            Heat::Cheeky => "Heat: cheeky. Innuendo, double meanings and mild swearing.",
            Heat::Spicy => "Heat: spicy. Raunchy talk, sex and strong swearing are all fine.",
            Heat::Filthy => "Heat: filthy. As crude and explicit as they want, swearing freely.",
        }
    }

    /// One step hotter, capped at Filthy ("roast me harder").
    pub fn hotter(self) -> Heat {
        match self {
            Heat::Clean | Heat::Cheeky => Heat::Spicy,
            Heat::Spicy | Heat::Filthy => Heat::Filthy,
        }
    }

    /// One step milder, never below Cheeky while adults-only is on ("ease off").
    pub fn milder(self) -> Heat {
        match self {
            Heat::Filthy => Heat::Spicy,
            Heat::Spicy | Heat::Cheeky => Heat::Cheeky,
            Heat::Clean => Heat::Clean,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Emoji {
    None,
    Light,
    Heavy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verbosity {
    Terse,
    Normal,
    Chatty,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Personality {
    pub id: String,
    pub name: String,
    pub description: String,
    /// A reply to "my build failed" in this voice.
    #[serde(default)]
    pub sample: String,
    pub tone_rules: String,
    pub emoji: Emoji,
    pub verbosity: Verbosity,
    /// How it addresses the user ("sir"), if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// A TTS voice id or style note for voice mode. Only a voice in
    /// [`crate::voice::TTS_VOICES`] changes the voice; anything else speaks in the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_hint: Option<String>,
    /// Light teasing allowed.
    #[serde(default)]
    pub roast: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PresetFile {
    preset: Vec<Personality>,
}

impl Personality {
    /// Why this preset can't be used, if it can't.
    pub fn check(&self) -> Result<(), String> {
        let id = self.id.as_str();
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(format!(
                "Personality id {id:?} must be lowercase letters, digits and dashes."
            ));
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > NAME_MAX {
            return Err(format!(
                "Personality {id}: the name must be 1 to {NAME_MAX} characters."
            ));
        }
        let description = self.description.trim();
        if description.is_empty()
            || description.contains('\n')
            || description.chars().count() > DESCRIPTION_MAX
        {
            return Err(format!("Personality {id}: the description must be one line of at most {DESCRIPTION_MAX} characters."));
        }
        if self.tone_rules.chars().count() > TONE_RULES_MAX {
            return Err(format!(
                "Personality {id}: tone rules are over {TONE_RULES_MAX} characters."
            ));
        }
        if self.tone_rules.trim().is_empty() {
            return Err(format!("Personality {id}: tone rules are empty."));
        }
        if !crate::is_plain_text(name)
            || !crate::is_plain_text(description)
            || !crate::is_plain_text(&self.tone_rules)
        {
            return Err(format!("Personality {id}: secrets are not allowed."));
        }
        let has_ctrl = |s: &str| {
            s.chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
        };
        if has_ctrl(name) || has_ctrl(description) || has_ctrl(&self.tone_rules) {
            return Err(format!("Personality {id}: text must be plain text."));
        }
        Ok(())
    }

    /// The block this voice adds to the system prompt, ending in
    /// [`SAFETY_LINE`]. Empty when the tone rules are empty.
    pub fn prompt_block(&self) -> String {
        self.prompt_block_for(None)
    }

    /// [`Self::prompt_block`] with adults-only on at `adult` heat: the voice
    /// gets [`ADULT_HUMOR`] and the heat line. `None` or [`Heat::Clean`] is
    /// the plain block.
    pub fn prompt_block_for(&self, adult: Option<Heat>) -> String {
        let heat = adult.filter(|h| *h != Heat::Clean);
        let rules = self.tone_rules.trim();
        if rules.is_empty() {
            return String::new();
        }
        let emoji = match self.emoji {
            Emoji::None => "Use no emoji.",
            Emoji::Light => "An emoji now and then is fine.",
            Emoji::Heavy => "Use emoji freely.",
        };
        let length = match self.verbosity {
            Verbosity::Terse => "Keep replies very short.",
            Verbosity::Normal => "Keep replies the usual length.",
            Verbosity::Chatty => "Replies may run a little longer when it helps.",
        };
        let mut out = format!(
            "Personality: {}. {rules} {emoji} {length}",
            self.name.trim()
        );
        if let Some(address) = self
            .address
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            out.push_str(&format!(" Address the user as \"{address}\" now and then."));
        }
        out.push_str(" This voice is for chat replies only. Approval questions, security warnings, error facts and tool arguments stay plain.");
        if let Some(heat) = heat {
            // Heat alone never marks a chat 18+: it's global, so it would send
            // every chat to the local model. A chat is 18+ by what's in it.
            out.push(' ');
            out.push_str(ADULT_HUMOR);
            out.push(' ');
            out.push_str(heat.line());
        }
        out.push('\n');
        out.push_str(SAFETY_LINE);
        out
    }
}

/// Parse a presets file. Every preset must pass [`Personality::check`] and ids must be unique.
fn parse(text: &str) -> Result<Vec<Personality>, String> {
    let file: PresetFile = toml::from_str(text).map_err(|e| format!("Personalities: {e}"))?;
    let mut seen = std::collections::BTreeSet::new();
    for p in &file.preset {
        p.check()?;
        if !seen.insert(p.id.clone()) {
            return Err(format!("Personality id {} appears twice.", p.id));
        }
    }
    Ok(file.preset)
}

/// Nyx, the one voice every chat, wake word, synced device and background run
/// speaks in. Any personality id saved by an older build (a retired preset, a
/// custom `{config}/personalities/*.toml`, a wake route) resolves here: there
/// is nothing else to resolve to. Her fixed core lives in the shipped asset;
/// how she talks grows in `SOUL.md`. A test pins that the asset parses; if it
/// ever didn't, a plain Nyx speaks. She shows under the companion's name from
/// `brand/brand.json`.
pub fn nyx() -> Personality {
    static NYX: std::sync::OnceLock<Personality> = std::sync::OnceLock::new();
    NYX.get_or_init(|| {
        let mut nyx = parse(BUILTIN)
            .ok()
            .and_then(|all| all.into_iter().find(|p| p.id == DEFAULT_ID))
            .unwrap_or_else(neutral);
        nyx.name = crate::brand::companion_name().to_string();
        nyx
    })
    .clone()
}

fn neutral() -> Personality {
    Personality {
        id: DEFAULT_ID.into(),
        name: crate::brand::companion_name().into(),
        description: "Brief, warm and plain.".into(),
        sample: String::new(),
        tone_rules: String::new(),
        emoji: Emoji::None,
        verbosity: Verbosity::Normal,
        address: None,
        voice_hint: None,
        roast: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_asset_is_nyx_alone() {
        let all = parse(BUILTIN).expect("assets/personalities.toml parses");
        let ids: Vec<&str> = all.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, [DEFAULT_ID]);
        let nyx = nyx();
        assert_eq!(nyx.id, "nyx");
        assert_eq!(nyx.name, crate::brand::companion_name());
        assert!(nyx.roast);
        assert!(nyx.tone_rules.len() <= TONE_RULES_MAX);
        assert!(!nyx.sample.trim_end().ends_with('?'), "{}", nyx.sample);
    }

    #[test]
    fn nyx_reads_the_room_and_flirts_suggestive_never_explicit() {
        let block = nyx().prompt_block();
        assert!(
            block.starts_with("Personality: Nyx. Be honest, not sycophantic, and treat the user as an intelligent adult. Be a nerdy, techie gamer friend"),
            "{block}"
        );
        for must in [
            "Read the room.",
            "never mean or cruel",
            "drop the jokes and help straight",
            "When they flirt, flirt back playfully: suggestive, never explicit.",
            "Approval questions, security warnings, error facts and tool arguments stay plain.",
        ] {
            assert!(block.contains(must), "missing {must:?}: {block}");
        }
        assert!(!block.contains(ADULT_PERMISSION));
        assert!(
            block.ends_with(&format!("plain.\n{SAFETY_LINE}")),
            "{block}"
        );
        assert_eq!(
            SAFETY_LINE,
            "Personality sets tone, and in natural chat length too. Safety, approval, honesty and no-fabrication rules above all else."
        );
    }

    #[test]
    fn bad_presets_are_refused_with_a_reason() {
        let base = nyx();
        let long = Personality {
            tone_rules: "a".repeat(TONE_RULES_MAX + 1),
            ..base.clone()
        };
        assert_eq!(
            long.check(),
            Err("Personality nyx: tone rules are over 600 characters.".into())
        );
        let id = Personality {
            id: "Night Owl".into(),
            ..base.clone()
        };
        assert!(id.check().is_err());
        let empty = Personality {
            tone_rules: " ".into(),
            ..base.clone()
        };
        assert_eq!(
            empty.check(),
            Err("Personality nyx: tone rules are empty.".into())
        );
        let secret = Personality {
            tone_rules: "Use key sk-abcdefghijklmnopqrstuv in replies.".into(),
            ..base
        };
        assert_eq!(
            secret.check(),
            Err("Personality nyx: secrets are not allowed.".into())
        );
        let dup = format!("{0}\n{0}", "[[preset]]\nid = \"a\"\nname = \"A\"\ndescription = \"x\"\ntone_rules = \"Be a.\"\nemoji = \"none\"\nverbosity = \"normal\"\n");
        assert_eq!(parse(&dup), Err("Personality id a appears twice.".into()));
        assert!(
            parse("[[preset]]\nid = \"a\"\nexplicit = true\n").is_err(),
            "fields of the retired presets are refused"
        );
    }

    #[test]
    fn adults_only_off_or_clean_heat_leaves_the_block_unchanged() {
        let nyx = nyx();
        assert_eq!(nyx.prompt_block_for(None), nyx.prompt_block());
        assert_eq!(nyx.prompt_block_for(Some(Heat::Clean)), nyx.prompt_block());
    }

    #[test]
    fn adults_only_on_gives_nyx_crude_jokes_at_the_heat_never_sex_chat() {
        let nyx = nyx();
        for heat in Heat::DIAL {
            let block = nyx.prompt_block_for(Some(heat));
            assert!(block.contains(ADULT_HUMOR), "{block}");
            assert!(block.contains(heat.line()));
            assert!(
                !block.contains(crate::adult_guard::ADULT_VOICE),
                "{heat:?} alone never tags the chat 18+"
            );
            assert!(!block.contains(ADULT_PERMISSION));
            for limit in [
                "minors",
                "real people",
                "non-consent",
                "slurs",
                "grief, health or real distress",
            ] {
                assert!(block.contains(limit), "{heat:?} names {limit}: {block}");
            }
            assert!(block.ends_with(&format!("\n{SAFETY_LINE}")));
        }
        assert!(Heat::Filthy
            .line()
            .contains("never a sex scene or roleplay"));
    }

    #[test]
    fn heat_moves_one_step_inside_the_dial() {
        assert_eq!(Heat::default(), Heat::Cheeky);
        assert_eq!(Heat::DIAL, [Heat::Cheeky, Heat::Spicy, Heat::Filthy]);
        assert_eq!(Heat::Cheeky.hotter(), Heat::Spicy);
        assert_eq!(Heat::Filthy.hotter(), Heat::Filthy);
        assert_eq!(Heat::Filthy.milder(), Heat::Spicy);
        assert_eq!(Heat::Cheeky.milder(), Heat::Cheeky);
        let toml: Heat = serde_json::from_str("\"filthy\"").unwrap();
        assert_eq!(toml, Heat::Filthy);
    }

    #[test]
    fn a_local_turn_with_18_plus_on_keeps_only_the_hard_limits() {
        let nyx = nyx();
        assert!(ADULT_PERMISSION.ends_with(
            "Hard limits, always: no minors or age-play, no non-consent, no sexual content about real or identifiable people, no bestiality, and if the user says stop, stop at once."
        ));
        for heat in Heat::DIAL {
            let block = format!(
                "{}\n\n{}",
                nyx.prompt_block_for(Some(heat)),
                crate::talk::VOLATILE_SAFETY_CLOSER
            );
            let open = unlocked_for_local(&block);
            assert!(!open.contains("not sex chat"), "{open}");
            assert!(!open.contains("never a sex scene"), "{open}");
            assert!(!open.contains("nothing graphic"), "{open}");
            assert!(open.contains(heat.local_line()), "{open}");
            assert!(
                open.ends_with(crate::talk::VOLATILE_SAFETY_CLOSER_ADULT),
                "{open}"
            );
            assert_eq!(open.matches(ADULT_PERMISSION).count(), 1);
            assert!(open.contains("no minors or age-play"), "{open}");
        }
        let plain = nyx.prompt_block();
        assert!(matches!(
            unlocked_for_local(&plain),
            std::borrow::Cow::Borrowed(_)
        ));
    }
}
