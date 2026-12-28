//! Preloaded Chat skills: short playbooks that ship with the app and load only
//! in normal Chat sessions (never in a project chat, where the vstack and coding
//! skills live).
//!
//! The text is compiled in, so an app update refreshes it without copying
//! anything to disk. The user removes a skill one at a time: its key goes into
//! `{skills dir}/.chat-removed`, a user file no update, preload refresh or
//! default-pack install ever rewrites. Restoring takes the key back out. There
//! is no whole-pack switch in either direction.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// `(folder, SKILL.md)` for every preloaded Chat skill: waves 1–2, then Print Lab.
pub const CHAT_SKILLS: &[(&str, &str)] = &[
    (
        "write-and-edit",
        include_str!("../assets/chat-skills/write-and-edit/SKILL.md"),
    ),
    (
        "summarize",
        include_str!("../assets/chat-skills/summarize/SKILL.md"),
    ),
    (
        "cited-research",
        include_str!("../assets/chat-skills/cited-research/SKILL.md"),
    ),
    (
        "explain-clearly",
        include_str!("../assets/chat-skills/explain-clearly/SKILL.md"),
    ),
    (
        "day-and-week-planner",
        include_str!("../assets/chat-skills/day-and-week-planner/SKILL.md"),
    ),
    (
        "brainstorm",
        include_str!("../assets/chat-skills/brainstorm/SKILL.md"),
    ),
    (
        "recipe-and-meals",
        include_str!("../assets/chat-skills/recipe-and-meals/SKILL.md"),
    ),
    (
        "game-master",
        include_str!("../assets/chat-skills/game-master/SKILL.md"),
    ),
    (
        "decision-helper",
        include_str!("../assets/chat-skills/decision-helper/SKILL.md"),
    ),
    (
        "shopping-comparison",
        include_str!("../assets/chat-skills/shopping-comparison/SKILL.md"),
    ),
    (
        "draft-a-message",
        include_str!("../assets/chat-skills/draft-a-message/SKILL.md"),
    ),
    (
        "study-buddy",
        include_str!("../assets/chat-skills/study-buddy/SKILL.md"),
    ),
    (
        "language-practice",
        include_str!("../assets/chat-skills/language-practice/SKILL.md"),
    ),
    (
        "quiz-and-flashcards",
        include_str!("../assets/chat-skills/quiz-and-flashcards/SKILL.md"),
    ),
    (
        "steelman-and-debate",
        include_str!("../assets/chat-skills/steelman-and-debate/SKILL.md"),
    ),
    (
        "story-partner",
        include_str!("../assets/chat-skills/story-partner/SKILL.md"),
    ),
    (
        "writing-coach",
        include_str!("../assets/chat-skills/writing-coach/SKILL.md"),
    ),
    (
        "name-and-tagline",
        include_str!("../assets/chat-skills/name-and-tagline/SKILL.md"),
    ),
    (
        "outline-anything",
        include_str!("../assets/chat-skills/outline-anything/SKILL.md"),
    ),
    (
        "trivia-night",
        include_str!("../assets/chat-skills/trivia-night/SKILL.md"),
    ),
    (
        "twenty-questions-and-word-games",
        include_str!("../assets/chat-skills/twenty-questions-and-word-games/SKILL.md"),
    ),
    (
        "roast-and-banter",
        include_str!("../assets/chat-skills/roast-and-banter/SKILL.md"),
    ),
    (
        "scene-partner",
        include_str!("../assets/chat-skills/scene-partner/SKILL.md"),
    ),
    (
        "workout-planner",
        include_str!("../assets/chat-skills/workout-planner/SKILL.md"),
    ),
    (
        "trip-planner",
        include_str!("../assets/chat-skills/trip-planner/SKILL.md"),
    ),
    (
        "money-literacy",
        include_str!("../assets/chat-skills/money-literacy/SKILL.md"),
    ),
    (
        "journal-and-reflect",
        include_str!("../assets/chat-skills/journal-and-reflect/SKILL.md"),
    ),
    (
        "habit-and-goal-coach",
        include_str!("../assets/chat-skills/habit-and-goal-coach/SKILL.md"),
    ),
    (
        "print-lab",
        include_str!("../assets/chat-skills/print-lab/SKILL.md"),
    ),
    (
        "creality-tuning",
        include_str!("../assets/chat-skills/creality-tuning/SKILL.md"),
    ),
    (
        "blender-splitting",
        include_str!("../assets/chat-skills/blender-splitting/SKILL.md"),
    ),
];

pub const CHAT_SKILL_REFUSED: &str = "chat skills are only available in Chat";

const REMOVED_FILE: &str = ".chat-removed";
const REMINDER_DESC_CAP: usize = 80;

fn removed_file(skills_dir: &Path) -> PathBuf {
    skills_dir.join(REMOVED_FILE)
}

fn key(name: &str) -> String {
    crate::skills::skill_name_key(name)
}

/// The text of the preloaded Chat skill `name`, if it is one.
pub fn body(name: &str) -> Option<&'static str> {
    let want = key(name);
    CHAT_SKILLS
        .iter()
        .find(|(folder, _)| key(folder) == want)
        .map(|(_, text)| *text)
}

/// Whether `name` is one of the preloaded Chat skills.
pub fn is_chat_skill_name(name: &str) -> bool {
    body(name).is_some()
}

/// Keys the user removed. A missing or unreadable file means none removed.
pub fn removed_in(skills_dir: &Path) -> BTreeSet<String> {
    fs::read_to_string(removed_file(skills_dir))
        .unwrap_or_default()
        .lines()
        .map(key)
        .filter(|k| !k.is_empty())
        .collect()
}

/// Whether the user removed the Chat skill `name`.
pub fn is_removed_in(skills_dir: &Path, name: &str) -> bool {
    removed_in(skills_dir).contains(&key(name))
}

/// Remove or restore one preloaded Chat skill. A name that is not a preloaded
/// Chat skill is refused, so the file only ever names real ones.
pub fn set_removed_in(skills_dir: &Path, name: &str, removed: bool) -> Result<(), String> {
    if !is_chat_skill_name(name) {
        return Err(format!("{name} isn't a preloaded Chat skill."));
    }
    let mut keys = removed_in(skills_dir);
    if removed {
        keys.insert(key(name));
    } else {
        keys.remove(&key(name));
    }
    fs::create_dir_all(skills_dir).map_err(|e| e.to_string())?;
    let mut text = String::new();
    for k in &keys {
        text.push_str(k);
        text.push('\n');
    }
    let tmp = skills_dir.join(".chat-removed.tmp");
    fs::write(&tmp, text).map_err(|e| e.to_string())?;
    fs::rename(&tmp, removed_file(skills_dir)).map_err(|e| e.to_string())
}

/// The Chat prompt block naming the skills the user still has. Empty when all
/// were removed.
pub fn reminder(skills_dir: &Path, print_lab_available: bool) -> String {
    let removed = removed_in(skills_dir);
    let mut out = String::new();
    for (folder, text) in CHAT_SKILLS {
        // Specialty playbooks remain discoverable in Skills and the skill tool,
        // but do not add tokens to unrelated Chat prompts on machines without
        // printing tools. Only advertise them when the workspace can use them.
        if !print_lab_available
            && matches!(
                *folder,
                "print-lab" | "creality-tuning" | "blender-splitting"
            )
        {
            continue;
        }
        if removed.contains(&key(folder)) {
            continue;
        }
        let desc = text
            .lines()
            .find_map(|l| l.strip_prefix("description:"))
            .map(|d| d.trim().trim_matches('"'))
            .unwrap_or("");
        let desc = desc.split_once(": ").map_or(desc, |(_, rest)| rest);
        out.push_str(&format!(
            "- {folder}: {}\n",
            crate::skills::clip_chars(desc, REMINDER_DESC_CAP)
        ));
    }
    if out.is_empty() {
        return String::new();
    }
    format!(
        "<chat_skills>\nLoad one with the skill tool only when the request clearly matches. \
         Skills never send, spend, or write to other apps unless the user clearly asks.\n{out}</chat_skills>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        crate::harness::test_dir(tag)
    }

    #[test]
    fn all_thirty_one_skills_ship_wave_one_first() {
        let names: Vec<&str> = CHAT_SKILLS.iter().map(|(n, _)| *n).collect();
        assert_eq!(names.len(), 31);
        assert_eq!(
            names[..8],
            [
                "write-and-edit",
                "summarize",
                "cited-research",
                "explain-clearly",
                "day-and-week-planner",
                "brainstorm",
                "recipe-and-meals",
                "game-master",
            ]
        );
        assert_eq!(
            names[8..],
            [
                "decision-helper",
                "shopping-comparison",
                "draft-a-message",
                "study-buddy",
                "language-practice",
                "quiz-and-flashcards",
                "steelman-and-debate",
                "story-partner",
                "writing-coach",
                "name-and-tagline",
                "outline-anything",
                "trivia-night",
                "twenty-questions-and-word-games",
                "roast-and-banter",
                "scene-partner",
                "workout-planner",
                "trip-planner",
                "money-literacy",
                "journal-and-reflect",
                "habit-and-goal-coach",
                "print-lab",
                "creality-tuning",
                "blender-splitting",
            ]
        );
    }

    #[test]
    fn every_skill_parses_stays_short_and_carries_its_rail() {
        for (folder, text) in CHAT_SKILLS {
            let parsed = crate::skills::parse_chat_skill(folder, text)
                .unwrap_or_else(|| panic!("{folder} does not parse"));
            assert_eq!(&parsed.0, folder);
            assert!(!parsed.1.is_empty(), "{folder} has no description");
            assert!(text.len() < 1_400, "{folder} is {} bytes", text.len());
            assert!(text.contains("Rails:"), "{folder} lacks a Rails line");
            assert!(
                text.contains("unless the user clearly asks"),
                "{folder} lacks the no-send, no-spend rail"
            );
        }
    }

    #[test]
    fn every_web_skill_degrades_honestly_offline() {
        for name in ["cited-research", "shopping-comparison", "trip-planner"] {
            let text = body(name).unwrap();
            assert!(text.contains("say you are offline"), "{name}");
            assert!(text.contains("Never present a guess as fact"), "{name}");
        }
        assert!(body("shopping-comparison").unwrap().contains("unchecked"));
        assert!(body("trip-planner").unwrap().contains("unchecked"));
    }

    #[test]
    fn small_local_skills_wait_for_the_user() {
        assert!(body("explain-clearly")
            .unwrap()
            .contains("Then wait for the user"));
        assert!(body("brainstorm").unwrap().contains("Stop and ask"));
        assert!(body("write-and-edit")
            .unwrap()
            .contains("at most three short bullets"));
        for (name, line) in [
            ("study-buddy", "Stop and wait for the answer."),
            ("quiz-and-flashcards", "Stop and wait for the answer."),
            ("trivia-night", "Stop and wait for the answer."),
            ("scene-partner", "stop and wait."),
            (
                "twenty-questions-and-word-games",
                "then stop and wait for the reply.",
            ),
            ("story-partner", "about 100 to 150 words, then stop"),
            (
                "outline-anything",
                "Stop and ask what to move, cut, or expand.",
            ),
            ("writing-coach", "Stop and wait."),
        ] {
            assert!(body(name).unwrap().contains(line), "{name}");
        }
    }

    #[test]
    fn care_skills_keep_their_safety_lines() {
        assert!(body("workout-planner")
            .unwrap()
            .contains("check with a clinician first"));
        assert!(body("money-literacy")
            .unwrap()
            .contains("education, not financial, tax, or legal advice"));
        assert!(body("journal-and-reflect")
            .unwrap()
            .contains("local emergency or crisis services"));
        assert!(body("roast-and-banter")
            .unwrap()
            .contains("never at body, health, family, race, religion, gender"));
        assert!(body("story-partner").unwrap().contains("involving minors"));
    }

    #[test]
    fn remove_and_restore_one_skill_leaves_the_rest() {
        let d = dir("chat-skills-remove");
        assert!(removed_in(&d).is_empty());
        set_removed_in(&d, "Summarize", true).unwrap();
        assert_eq!(
            removed_in(&d).into_iter().collect::<Vec<_>>(),
            vec!["summarize".to_string()]
        );
        assert!(is_removed_in(&d, "summarize"));
        assert!(!is_removed_in(&d, "brainstorm"));
        set_removed_in(&d, "brainstorm", true).unwrap();
        set_removed_in(&d, "summarize", false).unwrap();
        assert_eq!(
            removed_in(&d).into_iter().collect::<Vec<_>>(),
            vec!["brainstorm".to_string()]
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_name_that_is_not_a_chat_skill_is_refused() {
        let d = dir("chat-skills-refuse");
        let err = set_removed_in(&d, "tdd", true).unwrap_err();
        assert_eq!(err, "tdd isn't a preloaded Chat skill.");
        assert!(!removed_file(&d).exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn reminder_lists_kept_skills_and_drops_removed_ones() {
        let d = dir("chat-skills-reminder");
        let all = reminder(&d, true);
        assert!(all.starts_with("<chat_skills>"));
        let compact = reminder(&d, false);
        assert_eq!(compact.matches("\n- ").count(), 28);
        assert!(!compact.contains("print-lab"));
        assert!(!compact.contains("creality-tuning"));
        assert!(!compact.contains("blender-splitting"));
        assert_eq!(all.matches("\n- ").count(), 31, "{all}");
        assert!(all.contains("- game-master: "));
        set_removed_in(&d, "game-master", true).unwrap();
        let fewer = reminder(&d, true);
        assert_eq!(fewer.matches("\n- ").count(), 30, "{fewer}");
        assert!(!fewer.contains("game-master"));
        assert!(all.len() < 3_400, "reminder is {} bytes", all.len());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn removed_list_survives_a_simulated_update() {
        let d = dir("chat-skills-update");
        set_removed_in(&d, "recipe-and-meals", true).unwrap();
        // An update only swaps the compiled-in text; it never writes the file.
        let before = fs::read_to_string(removed_file(&d)).unwrap();
        let _fresh_text = reminder(&d, true);
        let _again = body("recipe-and-meals");
        assert_eq!(fs::read_to_string(removed_file(&d)).unwrap(), before);
        assert!(is_removed_in(&d, "recipe-and-meals"));
        assert!(!reminder(&d, true).contains("recipe-and-meals"));
        let _ = fs::remove_dir_all(&d);
    }
}
