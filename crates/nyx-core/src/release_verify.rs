//! Signed release updates: pick the channel's GitHub release and check a
//! download before anything is installed. `SHA256SUMS`
//! lists every asset's SHA-256 and `SHA256SUMS.minisig` signs that list
//! (see `.github/workflows/release.yml`). With a public key shipped, a
//! download (the model catalog today) is used only when the signature
//! verifies with that key and its hash matches; anything else is refused with
//! a named reason. No HTTP here.

use sha2::{Digest, Sha256};

use crate::Channel;

/// Ordered GitHub repo slugs for release lookup. GrokHub is canonical today
/// (first request succeeds before the rename). Nyx-Agent is the planned name;
/// tried when the first name fails so installed copies keep updating.
pub const RELEASE_REPO_SLUGS: &[&str] = &[
    "blackviperxiii-ui/GrokHub",
    "blackviperxiii-ui/Nyx-Agent",
];

/// The newest full release on the live name (never a pre-release).
pub const GITHUB_LATEST_API: &str =
    "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases/latest";

/// Newest first on the live name, drafts hidden for anonymous reads.
pub const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases?per_page=30";

/// Stable or beta release-list URL for one `owner/repo` slug.
pub fn releases_api_url(slug: &str, channel: Channel) -> String {
    match channel {
        Channel::Stable => format!("https://api.github.com/repos/{slug}/releases/latest"),
        Channel::Beta => format!("https://api.github.com/repos/{slug}/releases?per_page=30"),
    }
}

/// Ordered release-list URLs for `channel` (GrokHub, then Nyx-Agent).
pub fn releases_apis(channel: Channel) -> Vec<String> {
    RELEASE_REPO_SLUGS
        .iter()
        .map(|slug| releases_api_url(slug, channel))
        .collect()
}

/// First (live) API URL. Prefer [`releases_apis`] for lookup across the rename.
pub fn releases_api(channel: Channel) -> String {
    releases_api_url(RELEASE_REPO_SLUGS[0], channel)
}

/// `owner/repo` from a releases API URL, when the path matches.
fn slug_from_releases_api(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://api.github.com/repos/")?;
    let (slug, _) = rest.split_once("/releases")?;
    Some(slug)
}

/// Try each release-list URL in order. `fetch` returns the body, or a short
/// reason when that name fails (HTTP status, network, guard). An empty or
/// unparseable list is non-fatal; only when every name fails is an error
/// returned, naming each reason.
pub fn find_release_from_apis<F>(
    channel: Channel,
    urls: &[String],
    mut fetch: F,
) -> Result<Release, String>
where
    F: FnMut(&str) -> Result<String, String>,
{
    let mut errors = Vec::new();
    for url in urls {
        let label = slug_from_releases_api(url).unwrap_or(url.as_str());
        match fetch(url) {
            Ok(body) => {
                let releases = parse_releases(&body);
                if let Some(r) = pick_release(&releases, channel) {
                    return Ok(r.clone());
                }
                if releases.is_empty() {
                    errors.push(format!("{label}: empty or unparseable release list"));
                } else {
                    errors.push(format!("{label}: no {} release yet", channel.as_str()));
                }
            }
            Err(why) => errors.push(format!("{label}: {why}")),
        }
    }
    Err(format!(
        "couldn't find a {} release ({})",
        channel.as_str(),
        errors.join("; ")
    ))
}
pub const SUMS_NAME: &str = "SHA256SUMS";
pub const SIG_NAME: &str = "SHA256SUMS.minisig";

/// The release signing public key (`packaging/minisign.pub`).
/// `the_shipped_key_matches_packaging` fails when the file and this differ.
pub const RELEASE_PUBKEY: Option<&str> = Some(include_str!("../../../packaging/minisign.pub"));

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub prerelease: bool,
    pub draft: bool,
    /// `created_at` (RFC 3339, UTC): the tagged commit's time, so it orders builds.
    pub created: String,
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    pub fn asset(&self, name: &str) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// "2.13.1" from `v2.13.1`, "2.13.1-beta.3" from `v2.13.1-beta.3`,
    /// "2.13.1-beta (abc1234)" from legacy `beta-v2.13.1-abc1234`.
    pub fn version(&self) -> String {
        if let Some(rest) = self.tag.strip_prefix("beta-v") {
            return match rest.rsplit_once('-') {
                Some((ver, sha)) => format!("{ver}-beta ({sha})"),
                None => format!("{rest}-beta"),
            };
        }
        self.tag.trim_start_matches('v').to_string()
    }
}

/// Stable release tag: `vX.Y.Z` only (no prerelease suffix).
fn is_stable_release_tag(tag: &str) -> bool {
    let Some(rest) = tag.strip_prefix('v') else {
        return false;
    };
    let mut parts = rest.split('.');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(a), Some(b), Some(c), None)
            if !a.is_empty()
                && !b.is_empty()
                && !c.is_empty()
                && a.bytes().all(|x| x.is_ascii_digit())
                && b.bytes().all(|x| x.is_ascii_digit())
                && c.bytes().all(|x| x.is_ascii_digit())
    )
}

/// Semver beta tag: `vX.Y.Z-beta.N` (or a bare `vX.Y.Z-beta`).
fn is_beta_semver_tag(tag: &str) -> bool {
    let Some((num, n)) = tag.rsplit_once("-beta") else {
        return false;
    };
    let n_ok = n.is_empty()
        || n.strip_prefix('.')
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
    n_ok && is_stable_release_tag(num)
}

/// `GET …/releases` (a list) or one release object.
pub fn parse_releases(body: &str) -> Vec<Release> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let list = match v {
        serde_json::Value::Array(items) => items,
        one @ serde_json::Value::Object(_) => vec![one],
        _ => return Vec::new(),
    };
    list.iter()
        .filter_map(|r| {
            let tag = r.get("tag_name")?.as_str()?.trim().to_string();
            let assets = r
                .get("assets")
                .and_then(|a| a.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| {
                            Some(ReleaseAsset {
                                name: x.get("name")?.as_str()?.to_string(),
                                url: x.get("browser_download_url")?.as_str()?.to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(Release {
                tag,
                prerelease: r
                    .get("prerelease")
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false),
                draft: r.get("draft").and_then(|b| b.as_bool()).unwrap_or(false),
                created: r
                    .get("created_at")
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .to_string(),
                assets,
            })
        })
        .collect()
}

/// Stable takes the newest full release (`vX.Y.Z`); beta the newest beta
/// pre-release (`vX.Y.Z-beta.N` or legacy `beta-v*`). The list isn't reliably
/// in build order (a slow build publishes after a newer one), so the latest
/// `created_at` wins and list order only breaks ties.
pub fn pick_release(releases: &[Release], channel: Channel) -> Option<&Release> {
    releases
        .iter()
        .filter(|r| {
            !r.draft
                && match channel {
                    Channel::Stable => !r.prerelease && is_stable_release_tag(&r.tag),
                    Channel::Beta => {
                        r.prerelease && (r.tag.starts_with("beta-v") || is_beta_semver_tag(&r.tag))
                    }
                }
        })
        .fold(None, |best: Option<&Release>, r| match best {
            Some(b) if r.created <= b.created => Some(b),
            _ => Some(r),
        })
}

/// Release download prefixes this app trusts: the live name, the planned
/// hyphenated rename (`Nyx-Agent`), and the older no-hyphen spelling kept for
/// any install that still sees it (cleanup after the rename lands).
pub const RELEASE_DOWNLOAD_PREFIXES: &[&str] = &[
    "https://github.com/blackviperxiii-ui/GrokHub/releases/download/",
    "https://github.com/blackviperxiii-ui/Nyx-Agent/releases/download/",
    "https://github.com/blackviperxiii-ui/NyxAgent/releases/download/",
];

/// Only this repo's release downloads, and the URL must end in the asset's name.
pub fn download_url_ok(url: &str, name: &str) -> bool {
    let from_repo = RELEASE_DOWNLOAD_PREFIXES
        .iter()
        .any(|prefix| url.starts_with(prefix));
    from_repo && url.ends_with(&format!("/{name}")) && !name.contains('/') && !name.contains("..")
}

/// Why a signed download was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NoSignature,
    BadSignature,
    WrongKey,
    NotListed,
    HashMismatch,
}

impl Refusal {
    pub fn reason(&self) -> String {
        match self {
            Self::NoSignature => "the release isn't signed".into(),
            Self::BadSignature => "signature didn't verify".into(),
            Self::WrongKey => "it was signed with a different key".into(),
            Self::NotListed => "the download isn't listed in SHA256SUMS".into(),
            Self::HashMismatch => "the download's checksum didn't match".into(),
        }
    }
}

/// `sha256sum` lines: `<64 hex>  <name>` (or `*<name>` for binary mode).
pub fn parse_sums(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let (hash, name) = l.trim_end().split_once(char::is_whitespace)?;
            let name = name.trim_start().trim_start_matches('*');
            (hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) && !name.is_empty())
                .then(|| (hash.to_ascii_lowercase(), name.to_string()))
        })
        .collect()
}

/// Check one download. With a key: the signature over `sums` must verify
/// with it, then the asset's SHA-256 must match its `sums` line. With no key
/// shipped yet: the checksum alone.
pub fn verify_asset(
    pubkey: Option<&str>,
    sums: &str,
    sig: Option<&str>,
    name: &str,
    bytes: &[u8],
) -> Result<(), Refusal> {
    if let Some(pk) = pubkey {
        let sig = sig.ok_or(Refusal::NoSignature)?;
        let pk =
            minisign_verify::PublicKey::decode(pk.trim()).map_err(|_| Refusal::BadSignature)?;
        let sig =
            minisign_verify::Signature::decode(sig.trim()).map_err(|_| Refusal::BadSignature)?;
        match pk.verify(sums.as_bytes(), &sig, false) {
            Ok(()) => {}
            Err(minisign_verify::Error::UnexpectedKeyId) => return Err(Refusal::WrongKey),
            Err(_) => return Err(Refusal::BadSignature),
        }
    }
    let want = parse_sums(sums)
        .into_iter()
        .find(|(_, n)| n == name)
        .map(|(h, _)| h)
        .ok_or(Refusal::NotListed)?;
    let got = hex::encode(Sha256::digest(bytes));
    if got != want {
        return Err(Refusal::HashMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A throwaway test key pair; its secret half was never kept.
    const PUB_A: &str = "untrusted comment: minisign public key CB53A10AE47051AE\nRWSuUXDkCqFTy8aCWU95WxgzjtEf7hIRvFsHGNTsMnUNJM52KlpBfGYS\n";
    const PUB_B: &str = "untrusted comment: minisign public key AD0F30500746C86A\nRWRqyEYHUDAPrZr+FD3YApeEe2tbffPN2QVpWR2VgOB3A8IWgN6OelDz\n";
    const SUMS: &str = "a82d46432d0f6baa57ebb1b0e8a03307df6724580cc316c763e61ae1bfe8cccf  grokhub-linux-v9.9.9.tar.gz\n8e527193e30f66d04ad8a6f13d97f4d577a00dec5a936ccb968ea06ac332399f  grokhub-windows-v9.9.9.zip\n";
    const SIG_A: &str = "untrusted comment: signature from minisign secret key\nRUSuUXDkCqFTywkM99kAdB59lHEjxXHCvwXejm2aIWEwZkvY8ryGGeQv1kP/DwbWoUiK6t0Ap4T2qIpC5ZvQ19xwurPwtbqKlgc=\ntrusted comment: grokhub v9.9.9 SHA256SUMS\noH4W8+yEHIBuwIbbjoh4i8fO4uZeWygt/BAkA1j6j+BIo9Yh2zTrjYEWrsRDRkBOp3OcE50kjKj9uZIDUDCnAw==\n";
    const LINUX: &[u8] = b"linux-asset";
    const LINUX_NAME: &str = "grokhub-linux-v9.9.9.tar.gz";

    #[test]
    fn a_signed_listed_asset_verifies_and_every_tamper_is_refused() {
        assert_eq!(
            verify_asset(Some(PUB_A), SUMS, Some(SIG_A), LINUX_NAME, LINUX),
            Ok(())
        );
        assert_eq!(
            verify_asset(
                Some(PUB_A),
                SUMS,
                Some(SIG_A),
                "grokhub-windows-v9.9.9.zip",
                b"windows-asset"
            ),
            Ok(())
        );
        // Tampered asset.
        assert_eq!(
            verify_asset(Some(PUB_A), SUMS, Some(SIG_A), LINUX_NAME, b"linux-asset!"),
            Err(Refusal::HashMismatch)
        );
        // Tampered list: the signature no longer covers it.
        let edited = SUMS.replacen("a82d", "0000", 1);
        assert_eq!(
            verify_asset(Some(PUB_A), &edited, Some(SIG_A), LINUX_NAME, LINUX),
            Err(Refusal::BadSignature)
        );
        // Wrong key.
        assert_eq!(
            verify_asset(Some(PUB_B), SUMS, Some(SIG_A), LINUX_NAME, LINUX),
            Err(Refusal::WrongKey)
        );
        // Missing .minisig.
        assert_eq!(
            verify_asset(Some(PUB_A), SUMS, None, LINUX_NAME, LINUX),
            Err(Refusal::NoSignature)
        );
        // Garbage signature.
        assert_eq!(
            verify_asset(
                Some(PUB_A),
                SUMS,
                Some("not a signature"),
                LINUX_NAME,
                LINUX
            ),
            Err(Refusal::BadSignature)
        );
        // Not in the list.
        assert_eq!(
            verify_asset(
                Some(PUB_A),
                SUMS,
                Some(SIG_A),
                "grokhub-linux-v9.9.8.tar.gz",
                LINUX
            ),
            Err(Refusal::NotListed)
        );
        // No key shipped yet: the checksum alone decides.
        assert_eq!(verify_asset(None, SUMS, None, LINUX_NAME, LINUX), Ok(()));
        assert_eq!(
            verify_asset(None, SUMS, None, LINUX_NAME, b"other"),
            Err(Refusal::HashMismatch)
        );
    }

    fn release(tag: &str, prerelease: bool) -> String {
        release_at(tag, prerelease, "2026-10-11T18:00:00Z")
    }

    fn release_at(tag: &str, prerelease: bool, created: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","prerelease":{prerelease},"draft":false,"created_at":"{created}","assets":[
              {{"name":"grokhub-linux-v2.13.1.tar.gz","browser_download_url":"https://github.com/blackviperxiii-ui/GrokHub/releases/download/{tag}/grokhub-linux-v2.13.1.tar.gz"}},
              {{"name":"grokhub-windows-v2.13.1.zip","browser_download_url":"https://github.com/blackviperxiii-ui/GrokHub/releases/download/{tag}/grokhub-windows-v2.13.1.zip"}},
              {{"name":"GrokHub-Setup-2.13.1.exe","browser_download_url":"https://github.com/blackviperxiii-ui/GrokHub/releases/download/{tag}/GrokHub-Setup-2.13.1.exe"}},
              {{"name":"SHA256SUMS","browser_download_url":"https://github.com/blackviperxiii-ui/GrokHub/releases/download/{tag}/SHA256SUMS"}}]}}"#
        )
    }

    #[test]
    fn each_channel_picks_its_newest_release() {
        let body = format!(
            "[{},{},{},{}]",
            release("beta-v2.13.1-abc1234", true),
            release("v2.13.1", false),
            release("beta-v2.13.0-0000000", true),
            release("v2.13.0", false)
        );
        let all = parse_releases(&body);
        assert_eq!(all.len(), 4);
        let stable = pick_release(&all, Channel::Stable).unwrap();
        assert_eq!(
            (stable.tag.as_str(), stable.version()),
            ("v2.13.1", "2.13.1".to_string())
        );
        let beta = pick_release(&all, Channel::Beta).unwrap();
        assert_eq!(
            (beta.tag.as_str(), beta.version()),
            ("beta-v2.13.1-abc1234", "2.13.1-beta (abc1234)".to_string())
        );
        assert_eq!(stable.asset(SUMS_NAME).unwrap().name, "SHA256SUMS");
        assert_eq!(stable.asset(SIG_NAME), None);
        assert!(pick_release(
            &parse_releases(&format!("[{}]", release("v2.13.1", false))),
            Channel::Beta
        )
        .is_none());
        assert_eq!(parse_releases(&release("v2.13.1", false)).len(), 1);
        assert!(parse_releases("not json").is_empty());
        let a = stable.asset("grokhub-linux-v2.13.1.tar.gz").unwrap();
        assert!(download_url_ok(&a.url, &a.name));
        assert!(!download_url_ok(
            "https://evil.example/grokhub-linux-v2.13.1.tar.gz",
            &a.name
        ));
        assert!(!download_url_ok(
            "https://github.com/blackviperxiii-ui/GrokHub/releases/download/v2.13.1/other.tar.gz",
            &a.name
        ));
    }

    #[test]
    fn semver_beta_tags_are_prereleases_and_never_stable_picks() {
        let body = format!(
            "[{},{},{},{}]",
            release_at("v2.13.1-beta.2", true, "2026-10-11T17:00:00Z"),
            release_at("v2.13.1-beta.10", true, "2026-10-11T19:00:00Z"),
            release_at("v2.13.1", false, "2026-10-11T18:00:00Z"),
            release_at("beta-v2.13.1-abc1234", true, "2026-10-11T16:00:00Z")
        );
        let all = parse_releases(&body);
        let stable = pick_release(&all, Channel::Stable).unwrap();
        assert_eq!(stable.tag, "v2.13.1");
        // Newest by created_at among beta-channel tags (semver + legacy).
        let beta = pick_release(&all, Channel::Beta).unwrap();
        assert_eq!(beta.tag, "v2.13.1-beta.10");
        assert_eq!(beta.version(), "2.13.1-beta.10");
        // A prerelease tag must never be the stable pick even if mis-flagged.
        let misflagged =
            parse_releases(&release_at("v2.13.1-beta.3", false, "2026-10-12T00:00:00Z"));
        assert!(pick_release(&misflagged, Channel::Stable).is_none());
        assert!(is_beta_semver_tag("v2.13.1-beta.3"));
        assert!(is_beta_semver_tag("v2.13.1-beta"));
        assert!(!is_beta_semver_tag("v2.13.1"));
        assert!(!is_beta_semver_tag("v2.13.1-beta."));
        assert!(!is_beta_semver_tag("v2.13.1-beta.x"));
        assert!(!is_beta_semver_tag("beta-v2.13.1-abc1234"));
        assert!(!is_beta_semver_tag("2.13.1-beta.3"));
        assert!(is_stable_release_tag("v2.13.1"));
        assert!(!is_stable_release_tag("v2.13.1-beta.3"));
    }

    #[test]
    fn sums_lines_parse_in_text_and_binary_mode() {
        let parsed = parse_sums(&format!(
            "{}{}\nnot a line\n",
            SUMS, "A82D46432D0F6BAA57EBB1B0E8A03307DF6724580CC316C763E61AE1BFE8CCCF *bin.zip"
        ));
        assert_eq!(
            parsed,
            vec![
                (
                    "a82d46432d0f6baa57ebb1b0e8a03307df6724580cc316c763e61ae1bfe8cccf".to_string(),
                    LINUX_NAME.to_string()
                ),
                (
                    "8e527193e30f66d04ad8a6f13d97f4d577a00dec5a936ccb968ea06ac332399f".to_string(),
                    "grokhub-windows-v9.9.9.zip".to_string()
                ),
                (
                    "a82d46432d0f6baa57ebb1b0e8a03307df6724580cc316c763e61ae1bfe8cccf".to_string(),
                    "bin.zip".to_string()
                ),
            ]
        );
    }

    #[test]
    fn beta_takes_the_newest_build_even_when_an_older_one_published_last() {
        // As on 2026-10-11: d2efb8d's run finished after 29e8ac5's and GitHub listed it first.
        let body = format!(
            "[{},{},{}]",
            release_at("beta-v2.13.1-d2efb8d", true, "2026-10-11T18:20:03Z"),
            release_at("beta-v2.13.1-29e8ac5", true, "2026-10-11T18:33:17Z"),
            release_at("v2.13.1", false, "2026-10-10T20:44:35Z")
        );
        let all = parse_releases(&body);
        assert_eq!(
            pick_release(&all, Channel::Beta).unwrap().tag,
            "beta-v2.13.1-29e8ac5"
        );
        assert_eq!(pick_release(&all, Channel::Stable).unwrap().tag, "v2.13.1");
    }

    #[test]
    fn stable_asks_for_the_latest_release() {
        assert_eq!(
            RELEASE_REPO_SLUGS,
            &[
                "blackviperxiii-ui/GrokHub",
                "blackviperxiii-ui/Nyx-Agent"
            ]
        );
        assert_eq!(
            releases_api(Channel::Stable),
            "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases/latest"
        );
        assert_eq!(
            releases_api(Channel::Beta),
            "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases?per_page=30"
        );
        assert_eq!(
            releases_apis(Channel::Stable),
            vec![
                "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases/latest"
                    .to_string(),
                "https://api.github.com/repos/blackviperxiii-ui/Nyx-Agent/releases/latest"
                    .to_string(),
            ]
        );
        assert_eq!(
            releases_apis(Channel::Beta),
            vec![
                "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases?per_page=30"
                    .to_string(),
                "https://api.github.com/repos/blackviperxiii-ui/Nyx-Agent/releases?per_page=30"
                    .to_string(),
            ]
        );
        assert_eq!(
            releases_api_url("blackviperxiii-ui/Nyx-Agent", Channel::Stable),
            "https://api.github.com/repos/blackviperxiii-ui/Nyx-Agent/releases/latest"
        );
        assert_eq!(
            releases_api_url("blackviperxiii-ui/Nyx-Agent", Channel::Beta),
            "https://api.github.com/repos/blackviperxiii-ui/Nyx-Agent/releases?per_page=30"
        );
    }

    #[test]
    fn the_shipped_key_matches_packaging() {
        let file = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../packaging/minisign.pub"
        ))
        .ok();
        assert_eq!(
            RELEASE_PUBKEY.map(str::trim),
            file.as_deref().map(str::trim),
            "packaging/minisign.pub and RELEASE_PUBKEY must match"
        );
    }

    #[test]
    fn downloads_from_either_repo_name_pass_and_lookalikes_fail() {
        assert!(download_url_ok(
            "https://github.com/blackviperxiii-ui/GrokHub/releases/download/v3.9.0-beta.5/latest.json",
            "latest.json"
        ));
        assert!(download_url_ok(
            "https://github.com/blackviperxiii-ui/Nyx-Agent/releases/download/v3.9.0-beta.5/latest.json",
            "latest.json"
        ));
        assert!(download_url_ok(
            "https://github.com/blackviperxiii-ui/NyxAgent/releases/download/v3.9.0-beta.5/latest.json",
            "latest.json"
        ));
        assert!(download_url_ok(
            "https://github.com/blackviperxiii-ui/GrokHub/releases/download/v3.10.0/nyx-agent-v3.10.0-linux-amd64.deb",
            "nyx-agent-v3.10.0-linux-amd64.deb"
        ));
        assert!(download_url_ok(
            "https://github.com/blackviperxiii-ui/Nyx-Agent/releases/download/v3.10.0/nyx-agent-v3.10.0-linux-amd64.deb",
            "nyx-agent-v3.10.0-linux-amd64.deb"
        ));
        assert!(download_url_ok(
            "https://github.com/blackviperxiii-ui/NyxAgent/releases/download/v3.10.0/grokhub-shell-v3.10.0-linux-amd64.deb",
            "grokhub-shell-v3.10.0-linux-amd64.deb"
        ));
        // No-hyphen lookalikes.
        assert!(!download_url_ok(
            "https://github.com/blackviperxiii-ui/NyxAgentX/releases/download/v3.9.0-beta.5/latest.json",
            "latest.json"
        ));
        assert!(!download_url_ok(
            "https://github.com/someone-else/NyxAgent/releases/download/v3.9.0-beta.5/latest.json",
            "latest.json"
        ));
        assert!(!download_url_ok(
            "https://github.com/blackviperxiii-ui/NyxAgent.evil.example/releases/download/v1/latest.json",
            "latest.json"
        ));
        assert!(!download_url_ok(
            "http://github.com/blackviperxiii-ui/NyxAgent/releases/download/v1/latest.json",
            "latest.json"
        ));
        // Hyphenated lookalikes.
        assert!(!download_url_ok(
            "https://github.com/blackviperxiii-ui/Nyx-AgentX/releases/download/v3.9.0-beta.5/latest.json",
            "latest.json"
        ));
        assert!(!download_url_ok(
            "https://github.com/someone-else/Nyx-Agent/releases/download/v3.9.0-beta.5/latest.json",
            "latest.json"
        ));
        assert!(!download_url_ok(
            "https://github.com/blackviperxiii-ui/Nyx-Agent.evil.example/releases/download/v1/latest.json",
            "latest.json"
        ));
        assert!(!download_url_ok(
            "http://github.com/blackviperxiii-ui/Nyx-Agent/releases/download/v1/latest.json",
            "latest.json"
        ));
    }

    fn stable_body(repo: &str) -> String {
        format!(
            r#"{{"tag_name":"v3.12.0","prerelease":false,"draft":false,"created_at":"2026-12-01T00:00:00Z","assets":[
              {{"name":"latest.json","browser_download_url":"https://github.com/{repo}/releases/download/v3.12.0/latest.json"}},
              {{"name":"SHA256SUMS","browser_download_url":"https://github.com/{repo}/releases/download/v3.12.0/SHA256SUMS"}}]}}"#
        )
    }

    #[test]
    fn grokhub_success_skips_nyx_agent() {
        let urls = releases_apis(Channel::Stable);
        let mut hit = Vec::new();
        let release = find_release_from_apis(Channel::Stable, &urls, |url| {
            hit.push(url.to_string());
            assert!(
                url.contains("GrokHub"),
                "only GrokHub should be requested, got {url}"
            );
            Ok(stable_body("blackviperxiii-ui/GrokHub"))
        })
        .expect("GrokHub release");
        assert_eq!(release.tag, "v3.12.0");
        assert_eq!(hit.len(), 1);
        assert_eq!(
            hit[0],
            "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases/latest"
        );
    }

    #[test]
    fn grokhub_404_falls_back_to_nyx_agent() {
        let urls = releases_apis(Channel::Stable);
        let mut hit = Vec::new();
        let release = find_release_from_apis(Channel::Stable, &urls, |url| {
            hit.push(url.to_string());
            if url.contains("GrokHub") {
                Err("HTTP 404".into())
            } else {
                Ok(stable_body("blackviperxiii-ui/Nyx-Agent"))
            }
        })
        .expect("Nyx-Agent fallback");
        assert_eq!(release.tag, "v3.12.0");
        assert_eq!(
            hit,
            vec![
                "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases/latest"
                    .to_string(),
                "https://api.github.com/repos/blackviperxiii-ui/Nyx-Agent/releases/latest"
                    .to_string(),
            ]
        );
        let asset = release.asset("latest.json").unwrap();
        assert!(download_url_ok(&asset.url, "latest.json"));
        assert!(asset.url.contains("Nyx-Agent"));
    }

    #[test]
    fn grokhub_301_not_followed_falls_back_to_nyx_agent() {
        let urls = releases_apis(Channel::Beta);
        let mut hit = Vec::new();
        let beta_body = r#"[{"tag_name":"v3.12.0-beta.1","prerelease":true,"draft":false,"created_at":"2026-12-02T00:00:00Z","assets":[
              {"name":"latest.json","browser_download_url":"https://github.com/blackviperxiii-ui/Nyx-Agent/releases/download/v3.12.0-beta.1/latest.json"}]}]"#
            .to_string();
        let release = find_release_from_apis(Channel::Beta, &urls, |url| {
            hit.push(url.to_string());
            if url.contains("GrokHub") {
                Err("HTTP 301".into())
            } else {
                Ok(beta_body.clone())
            }
        })
        .expect("Nyx-Agent after unfollowed 301");
        assert_eq!(release.tag, "v3.12.0-beta.1");
        assert_eq!(
            hit,
            vec![
                "https://api.github.com/repos/blackviperxiii-ui/GrokHub/releases?per_page=30"
                    .to_string(),
                "https://api.github.com/repos/blackviperxiii-ui/Nyx-Agent/releases?per_page=30"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn both_endpoints_fail_names_each_reason() {
        let urls = releases_apis(Channel::Stable);
        let err = find_release_from_apis(Channel::Stable, &urls, |url| {
            if url.contains("GrokHub") {
                Err("HTTP 404".into())
            } else {
                Err("couldn't reach GitHub".into())
            }
        })
        .expect_err("both names failed");
        assert!(
            err.contains("couldn't find a stable release"),
            "combined error: {err}"
        );
        assert!(
            err.contains("blackviperxiii-ui/GrokHub: HTTP 404"),
            "GrokHub reason: {err}"
        );
        assert!(
            err.contains("blackviperxiii-ui/Nyx-Agent: couldn't reach GitHub"),
            "Nyx-Agent reason: {err}"
        );
    }
}
