//! Other names for the things a fact is about. A small built-in table of
//! games and hardware, the titles a rollup knows, and the user's own
//! nicknames ("X is my name for Y") fill a fact's `aliases` at write time,
//! so word search finds "Plays World of Warcraft" for "WoW" and "Has an RTX
//! 4080" for "GPU". The same table says what a fact is about (its category)
//! and which categories a turn names.

use super::schema::{Category, Profile};

/// One thing under several names. A fact that says any name or hint gets the
/// names it doesn't say as aliases.
struct Group {
    category: Category,
    names: &'static [&'static str],
    /// Words that point at the thing without being a name for it.
    hints: &'static [&'static str],
}

const GROUPS: &[Group] = &[
    Group {
        category: Category::Games,
        names: &["world of warcraft", "wow"],
        hints: &[],
    },
    Group {
        category: Category::Games,
        names: &["call of duty", "cod"],
        hints: &[],
    },
    Group {
        category: Category::Games,
        names: &["final fantasy xiv", "ffxiv"],
        hints: &[],
    },
    Group {
        category: Category::Games,
        names: &["grand theft auto", "gta"],
        hints: &[],
    },
    Group {
        category: Category::Games,
        names: &["path of exile", "poe"],
        hints: &[],
    },
    Group {
        category: Category::Games,
        names: &["diablo iv", "d4"],
        hints: &[],
    },
    Group {
        category: Category::Hardware,
        names: &["gpu", "graphics card"],
        hints: &["rtx", "gtx", "geforce", "radeon"],
    },
    Group {
        category: Category::Hardware,
        names: &["cpu", "processor"],
        hints: &["ryzen", "threadripper", "xeon"],
    },
];

/// Most aliases one fact keeps.
pub const ALIAS_CAP: usize = 12;

/// Words a multi-word name may skip when matched against a turn's words.
const GLUE: &[&str] = &["of", "the", "a", "an", "and"];

/// Lowercase alphanumeric runs.
fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// `phrase` as whole consecutive words of `text`, ignoring case.
pub fn says(text: &str, phrase: &str) -> bool {
    let hay = tokens(text);
    let needle = tokens(phrase);
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle.as_slice())
}

/// Every word of `phrase` but glue words is among `words` (a turn's
/// lowercase content words, stopwords already gone).
pub fn named_in(words: &[String], phrase: &str) -> bool {
    let needle: Vec<String> = tokens(phrase)
        .into_iter()
        .filter(|w| !GLUE.contains(&w.as_str()))
        .collect();
    !needle.is_empty() && needle.iter().all(|w| words.contains(w))
}

fn groups_in(text: &str) -> impl Iterator<Item = &'static Group> + '_ {
    GROUPS.iter().filter(move |g| {
        g.names
            .iter()
            .chain(g.hints)
            .any(|phrase| says(text, phrase))
    })
}

/// The short name's long form ("wow" → "world of warcraft"), for the topic
/// key: the first name of a games group whose other name is `word`.
pub fn spelled_out(word: &str) -> Option<&'static str> {
    GROUPS
        .iter()
        .filter(|g| g.category == Category::Games)
        .find(|g| g.names[1..].contains(&word))
        .map(|g| g.names[0])
}

/// The built-in names `body` doesn't say for the things it does.
pub fn aliases_for(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for group in groups_in(body) {
        for name in group.names {
            if !says(body, name) && !out.iter().any(|a| a == name) {
                out.push((*name).to_string());
            }
        }
    }
    out
}

/// What `body` is about by the table: the first group it names.
pub fn category_for(body: &str) -> Option<Category> {
    groups_in(body).next().map(|g| g.category)
}

/// The categories whose table names a turn's `words` hold.
pub fn categories_named(words: &[String]) -> Vec<Category> {
    let mut out = Vec::new();
    for group in GROUPS {
        if group
            .names
            .iter()
            .chain(group.hints)
            .any(|p| named_in(words, p))
            && !out.contains(&group.category)
        {
            out.push(group.category);
        }
    }
    out
}

/// "X is my name for Y" → (X, Y), trimmed, a trailing period dropped.
pub fn nickname(body: &str) -> Option<(String, String)> {
    let line = body.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.trim_end_matches(['.', '!']);
    let lower = line.to_ascii_lowercase();
    let at = lower.find(" is my name for ")?;
    let nick = line[..at].trim().trim_matches(['"', '\'']);
    let long = line[at + " is my name for ".len()..]
        .trim()
        .trim_matches(['"', '\'']);
    let long = long
        .strip_prefix("my ")
        .or_else(|| long.strip_prefix("My "))
        .unwrap_or(long)
        .trim();
    (!nick.is_empty() && !long.is_empty()).then(|| (nick.to_string(), long.to_string()))
}

/// Fill a user-model fact's schema 2 keys from its body before it is
/// written: the category the table gives when none is set, and the aliases
/// the table and `nicknames` add to the ones already there. An alias the
/// body already says, a repeat, or one the collection gate would refuse is
/// dropped; at most [`ALIAS_CAP`] stay.
pub fn fill(profile: &mut Profile, body: &str, nicknames: &[(String, String)]) {
    if profile.category.is_none() {
        profile.category = category_for(body);
    }
    let mut found = std::mem::take(&mut profile.aliases);
    found.extend(aliases_for(body));
    for (nick, long) in nicknames {
        if says(body, long) {
            found.push(nick.clone());
        }
    }
    let mut kept: Vec<String> = Vec::new();
    for alias in found {
        let alias = alias.trim().to_string();
        let fresh = !alias.is_empty()
            && !alias.contains(['\n', '\r'])
            && !says(body, &alias)
            && !kept.iter().any(|k| k.eq_ignore_ascii_case(&alias))
            && super::admit::admit("alias", &[], &alias).is_ok();
        if fresh && kept.len() < ALIAS_CAP {
            kept.push(alias);
        }
    }
    profile.aliases = kept;
}

/// Words a fact line says about anything: they show nothing about whether a
/// reply used that fact.
const GENERIC: &[&str] = &[
    "the", "and", "not", "but", "you", "your", "are", "was", "for", "with", "that", "this", "its",
    "has", "have", "had", "likes", "like", "plays", "play", "uses", "use", "prefers", "prefer",
    "often", "reads", "wants", "needs", "owns", "user", "who", "from", "about", "into", "one",
    "all", "any", "always", "never", "usually",
];

/// The smallest rule for "the reply used this recalled fact": the reply
/// says, as a whole word or phrase, one of the fact's aliases or one of its
/// distinctive words (3+ characters, not a [`GENERIC`] word).
pub fn reply_uses(body: &str, aliases: &[String], reply: &str) -> bool {
    let reply_words = tokens(reply);
    if aliases.iter().any(|a| says(reply, a)) {
        return true;
    }
    tokens(body)
        .into_iter()
        .filter(|w| w.chars().count() >= 3 && !GENERIC.contains(&w.as_str()))
        .any(|w| reply_words.contains(&w))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_table_names_games_and_hardware_both_ways() {
        assert_eq!(aliases_for("Plays World of Warcraft"), words(&["wow"]));
        assert_eq!(
            aliases_for("Plays WoW on Fridays"),
            words(&["world of warcraft"])
        );
        assert_eq!(
            aliases_for("Has an RTX 4080"),
            words(&["gpu", "graphics card"])
        );
        assert_eq!(aliases_for("graphics card is a GTX 1080"), words(&["gpu"]));
        assert_eq!(aliases_for("Likes roguelikes"), Vec::<String>::new());
        assert_eq!(aliases_for("Wowed by the view"), Vec::<String>::new());
        assert_eq!(category_for("Has an RTX 4080"), Some(Category::Hardware));
        assert_eq!(category_for("Plays WoW"), Some(Category::Games));
        assert_eq!(category_for("Likes roguelikes"), None);
        assert_eq!(
            categories_named(&words(&["anything", "new", "wow", "tonight"])),
            vec![Category::Games]
        );
        assert_eq!(categories_named(&words(&["gpu"])), vec![Category::Hardware]);
        assert_eq!(
            categories_named(&words(&["world", "warcraft"])),
            vec![Category::Games]
        );
        assert_eq!(categories_named(&words(&["card"])), Vec::new());
        assert_eq!(spelled_out("wow"), Some("world of warcraft"));
        assert_eq!(spelled_out("gpu"), None);
    }

    #[test]
    fn fill_keeps_given_aliases_drops_repeats_and_never_overrides_a_category() {
        let mut p = Profile {
            category: Some(Category::Games),
            aliases: words(&["Hearthstone", "World of Warcraft", "wow", "a/b/c"]),
            ..Profile::default()
        };
        fill(&mut p, "Has World of Warcraft installed on D:", &[]);
        assert_eq!(p.category, Some(Category::Games));
        assert_eq!(p.aliases, words(&["Hearthstone", "wow"]));
        let mut p = Profile::default();
        let nicks = vec![("Bones".to_string(), "Dell laptop".to_string())];
        fill(&mut p, "Has a Dell laptop for travel", &nicks);
        assert_eq!(p.aliases, words(&["Bones"]));
        assert_eq!(p.category, None);
    }

    #[test]
    fn nicknames_and_reply_use() {
        assert_eq!(
            nickname("Bones is my name for my Dell laptop."),
            Some(("Bones".to_string(), "Dell laptop".to_string()))
        );
        assert_eq!(nickname("Plays WoW"), None);
        let gpu = words(&["gpu"]);
        assert!(reply_uses(
            "Has an RTX 4080",
            &gpu,
            "Your RTX 4080 can run it."
        ));
        assert!(reply_uses("Has an RTX 4080", &gpu, "That GPU is plenty."));
        assert!(!reply_uses(
            "Has an RTX 4080",
            &gpu,
            "It has plenty of room."
        ));
        assert!(!reply_uses("Likes roguelikes", &[], "Sure, I like that."));
    }

    #[test]
    fn nickname_survives_unicode_case_expansion() {
        assert_eq!(
            nickname("İstanbul box is my name for my server."),
            Some(("İstanbul box".to_string(), "server".to_string()))
        );
    }
}
