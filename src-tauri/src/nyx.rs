//! Nyx in the shell window: which of her pictures the chat's face and dock
//! show for what the chat is doing. The pictures are the cabin's
//! (`nyx_core::companion::wardrobe`), bundled with the UI; this only names
//! them. Explicit art comes back only while Settings → Personality →
//! Adults-only personalities is on.

use std::collections::HashMap;

use nyx_core::companion::{wardrobe, Mood};
use serde::Serialize;

/// One set of poses, each a path from the repo root
/// (`brand/nyx/actions/coding/2.jpg`). `set` names the set, so the UI moves
/// to the next pose only when the set or `mood`, what the chat is doing
/// under any outfit, changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NyxLook {
    pub set: String,
    pub poses: Vec<String>,
    pub explicit: bool,
    pub mood: Mood,
}

/// What the chat is doing, as a mood: a running tool's title picks Working,
/// Doctor, Reading or Writing; otherwise the mood the UI sent, when it is
/// one the chat can be in. The shell watches no games, so Gaming (and the
/// outfit-only moods, which come from the voice) read as Hanging out.
pub fn activity(mood: Option<Mood>, tool: Option<&str>) -> Mood {
    if let Some(title) = tool {
        return wardrobe::tool_mood(title);
    }
    match mood {
        Some(
            m @ (Mood::Working | Mood::Doctor | Mood::Reading | Mood::Writing | Mood::Thinking),
        ) => m,
        _ => Mood::HangingOut,
    }
}

/// Nyx's set for `activity`. None for explicit art with `explicit_on` off.
pub fn look(explicit_on: bool, activity: Mood) -> Option<NyxLook> {
    wardrobe::dock_look(activity, explicit_on).map(|l| NyxLook {
        set: l.set.to_string(),
        poses: l.poses.iter().map(|p| p.to_string()).collect(),
        explicit: l.explicit,
        mood: activity,
    })
}

/// Settings → Personality's picture for Nyx, when `ids` asks for her.
pub fn tiles(ids: &[String]) -> HashMap<String, String> {
    ids.iter()
        .filter(|id| *id == nyx_core::personality::DEFAULT_ID)
        .map(|id| (id.clone(), wardrobe::thumbnail().to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_explicit_art(path: &str) -> bool {
        path == "brand/nyx-viper.jpg" || path == "brand/nyx-raunchy.jpg"
    }

    #[test]
    fn the_chat_picks_the_mood_and_never_gaming() {
        assert_eq!(
            activity(None, Some("web_fetch https://example.com")),
            Mood::Reading
        );
        assert_eq!(
            activity(Some(Mood::Thinking), Some("cleanup disk")),
            Mood::Doctor
        );
        assert_eq!(activity(Some(Mood::Thinking), None), Mood::Thinking);
        assert_eq!(activity(Some(Mood::Working), None), Mood::Working);
        assert_eq!(activity(None, None), Mood::HangingOut);
        assert_eq!(activity(Some(Mood::Gaming), None), Mood::HangingOut);
        assert_eq!(activity(Some(Mood::Raunchy), None), Mood::HangingOut);
        assert_eq!(activity(Some(Mood::Viper), None), Mood::HangingOut);
    }

    #[test]
    fn nyx_follows_the_chat() {
        let nyx = look(false, Mood::Working).expect("Nyx has art");
        assert_eq!(nyx.set, "working");
        assert_eq!(nyx.poses.len(), 10);
        assert_eq!(nyx.poses[0], "brand/nyx-working.jpg");
        assert!(!nyx.explicit);
        assert_eq!(nyx.mood, Mood::Working);
        assert_eq!(
            look(false, Mood::Thinking).map(|l| l.set),
            Some("thinking".to_string())
        );
    }

    #[test]
    fn nyx_look_hides_explicit_art_with_adults_only_off() {
        for mood in Mood::ALL {
            if let Some(shown) = look(false, mood) {
                assert!(!shown.explicit, "{mood:?}");
                for path in &shown.poses {
                    assert!(!is_explicit_art(path), "{mood:?} shows {path}");
                }
            }
            assert!(
                look(false, activity(Some(mood), None)).is_some(),
                "{mood:?}"
            );
        }
    }

    #[test]
    fn tiles_name_nyx_alone() {
        let ids: Vec<String> = ["nyx", "pirate", "whore", "pirate-copy"]
            .map(String::from)
            .to_vec();
        let tiles = tiles(&ids);
        assert_eq!(tiles.len(), 1);
        assert_eq!(tiles["nyx"], "brand/nyx-hanging-out.jpg");
    }
}
