//! A mod the user downloaded in their browser (a free Nexus account, or a
//! CurseForge file without a direct link): find it in Downloads by its file
//! name and size, downloaded after they clicked. Newer Nexus files come with
//! a storage key in place of a name, so those match on the token Nexus puts
//! in the saved name, or else on size alone.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Whether `found` is `want` or the browser's renamed copy (`name (1).zip`).
fn same_name(found: &str, want: &str) -> bool {
    if found.eq_ignore_ascii_case(want) {
        return true;
    }
    let (stem, ext) = match want.rsplit_once('.') {
        Some((s, e)) => (s, format!(".{e}")),
        None => (want, String::new()),
    };
    let found_low = found.to_ascii_lowercase();
    let Some(rest) = found_low
        .strip_prefix(&stem.to_ascii_lowercase())
        .and_then(|r| r.strip_suffix(&ext.to_ascii_lowercase()))
    else {
        return false;
    };
    rest.strip_prefix(" (")
        .and_then(|r| r.strip_suffix(')'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A finished archive download. Browsers give unfinished ones another
/// extension (`.crdownload`, `.part`).
fn is_archive(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "zip" | "7z" | "rar"))
}

/// Whether `name` holds `token` as a word of its own, as in
/// `Mod 30379 2.3.1 2026-08-27T16-52Z s6Og0dG94.7z`.
fn has_token(name: &str, token: &str) -> bool {
    !token.is_empty()
        && name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == token)
}

/// The newest file in `downloads` named like `file_name`, changed after
/// `since`, and `size` bytes when the size is known (not 0). A `file_name`
/// with a `/` is a storage key (`key#token`): an archive carrying the token
/// matches it, or else any archive of exactly `size`.
pub fn find(downloads: &Path, file_name: &str, size: u64, since: SystemTime) -> Option<PathBuf> {
    let opaque = file_name.contains('/');
    let token = file_name.split_once('#').map_or("", |(_, t)| t);
    let mut best: Option<((bool, SystemTime), PathBuf)> = None;
    for e in std::fs::read_dir(downloads).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let tagged = opaque && has_token(&name, token);
        let fits = if opaque {
            is_archive(&name) && (tagged || size > 0)
        } else {
            same_name(&name, file_name)
        };
        if !fits {
            continue;
        }
        let Ok(meta) = e.metadata() else {
            continue;
        };
        let Ok(when) = meta.modified() else {
            continue;
        };
        if !meta.is_file() || when < since || (size > 0 && meta.len() != size) {
            continue;
        }
        let rank = (tagged, when);
        if best.as_ref().is_none_or(|(r, _)| rank > *r) {
            best = Some((rank, e.path()));
        }
    }
    best.map(|(_, p)| p)
}

/// The user's Downloads folder, when this PC has one.
pub fn downloads_folder() -> Option<PathBuf> {
    let dir = dirs::download_dir().or_else(|| crate::user_home().map(|h| h.join("Downloads")));
    #[cfg(any(test, feature = "test-support"))]
    let dir = dir.map(crate::test_support::files_root::refuse_real);
    dir.filter(|d| d.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::testing::temp_config;
    use std::time::Duration;

    #[test]
    fn a_download_is_matched_by_name_size_and_time() {
        let dir = temp_config("pickup");
        let since = SystemTime::now() - Duration::from_secs(5);
        std::fs::write(dir.join("SkyUI_5_2_SE-12604-5-2SE.7z"), b"12345").unwrap();
        std::fs::write(dir.join("Better Sky-1-0.zip"), b"123").unwrap();
        std::fs::write(dir.join("Better Sky-1-0 (1).zip"), b"12345").unwrap();
        std::fs::write(dir.join("Better Sky-1-0.zip.crdownload"), b"12345").unwrap();
        assert_eq!(
            find(&dir, "Better Sky-1-0.zip", 5, since),
            Some(dir.join("Better Sky-1-0 (1).zip"))
        );
        assert!(find(&dir, "Better Sky-1-0.zip", 0, since).is_some());
        assert_eq!(find(&dir, "Better Sky-1-0.zip", 9, since), None);
        let later = SystemTime::now() + Duration::from_secs(60);
        assert_eq!(
            find(&dir, "Better Sky-1-0.zip", 5, later),
            None,
            "older than the click"
        );
        assert!(same_name("a (12).zip", "a.zip"));
        assert!(!same_name("a (x).zip", "a.zip"));
        assert!(!same_name("ab.zip", "a.zip"));
    }

    #[test]
    fn an_opaque_storage_key_finds_the_newest_archive_of_its_size() {
        let dir = temp_config("pickup-opaque");
        let key = "be/db/9d/bedb9dce-bfbc-443e-a37b-7caf0824c401";
        let since = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let put = |name: &str, bytes: &[u8], at: i64| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            let shift = Duration::from_secs(at.unsigned_abs());
            let when = if at < 0 { since - shift } else { since + shift };
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            f.set_modified(when).unwrap();
        };
        put("old.zip", b"12345", -60);
        put("other-size.zip", b"123", 10);
        put("notes.txt", b"12345", 20);
        put("mod.zip.crdownload", b"12345", 30);
        assert_eq!(find(&dir, key, 5, since), None);

        put("Better Sky 1.0.7z", b"12345", 5);
        put("Better Sky 1.0 (1).ZIP", b"12345", 8);
        assert_eq!(
            find(&dir, key, 5, since),
            Some(dir.join("Better Sky 1.0 (1).ZIP"))
        );
        assert_eq!(find(&dir, key, 0, since), None, "no size, no match");
        assert_eq!(find(&dir, "named.zip", 5, since), None);

        let tagged = format!("{key}#587RqTYjW");
        assert_eq!(
            find(&dir, &tagged, 5, since),
            Some(dir.join("Better Sky 1.0 (1).ZIP")),
            "without the token on disk, size decides"
        );
        assert_eq!(find(&dir, &tagged, 0, since), None);
        let saved = "Menu 120352 3.13 2026-07-09T16-10Z 587RqTYjW-3-13 (1).7z";
        put(saved, b"12345", 2);
        assert_eq!(find(&dir, &tagged, 0, since), Some(dir.join(saved)));
        assert_eq!(find(&dir, &tagged, 5, since), Some(dir.join(saved)));
    }
}
