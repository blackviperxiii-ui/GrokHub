//! Free Pulse sources: Hacker News (Algolia), Reddit (public JSON), DuckDuckGo Lite
//! web search, GitHub release feeds, YouTube channel feeds and any RSS or Atom feed.
//! No keys, no paid search. This module builds the requests, parses the replies and
//! keeps the ETag cache; the app does the HTTP. Every item it yields has a title and
//! a real link.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::update_feed::{digest_card, UpdateCard};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    HackerNews,
    Reddit,
    WebSearch,
    GithubReleases,
    YouTube,
    Rss,
}

impl SourceKind {
    pub const ALL: [SourceKind; 6] = [
        SourceKind::HackerNews,
        SourceKind::Reddit,
        SourceKind::WebSearch,
        SourceKind::GithubReleases,
        SourceKind::YouTube,
        SourceKind::Rss,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::HackerNews => "Hacker News",
            Self::Reddit => "Reddit",
            Self::WebSearch => "Web search",
            Self::GithubReleases => "GitHub releases",
            Self::YouTube => "YouTube",
            Self::Rss => "RSS and changelogs",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::HackerNews => "hn",
            Self::Reddit => "reddit",
            Self::WebSearch => "web",
            Self::GithubReleases => "github",
            Self::YouTube => "youtube",
            Self::Rss => "rss",
        }
    }
}

fn yes() -> bool {
    true
}

/// Settings → Pulse → Sources. Each source can be off; the lists are what to follow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceSettings {
    #[serde(default = "yes")]
    pub hacker_news: bool,
    #[serde(default = "yes")]
    pub reddit: bool,
    /// DuckDuckGo Lite topic search (no API key).
    #[serde(default = "yes")]
    pub web_search: bool,
    #[serde(default = "yes")]
    pub github: bool,
    #[serde(default = "yes")]
    pub youtube: bool,
    #[serde(default = "yes")]
    pub rss: bool,
    /// RSS or Atom feed URLs.
    #[serde(default)]
    pub feeds: Vec<String>,
    /// `owner/name` GitHub repos whose releases to follow.
    #[serde(default)]
    pub repos: Vec<String>,
    /// Subreddit names without `r/`.
    #[serde(default)]
    pub subreddits: Vec<String>,
    /// YouTube channel ids (`UC…`).
    #[serde(default)]
    pub channels: Vec<String>,
}

impl Default for SourceSettings {
    fn default() -> Self {
        Self {
            hacker_news: true,
            reddit: true,
            web_search: true,
            github: true,
            youtube: true,
            rss: true,
            feeds: Vec::new(),
            repos: Vec::new(),
            subreddits: Vec::new(),
            channels: Vec::new(),
        }
    }
}

impl SourceSettings {
    pub fn on(&self, kind: SourceKind) -> bool {
        match kind {
            SourceKind::HackerNews => self.hacker_news,
            SourceKind::Reddit => self.reddit,
            SourceKind::WebSearch => self.web_search,
            SourceKind::GithubReleases => self.github,
            SourceKind::YouTube => self.youtube,
            SourceKind::Rss => self.rss,
        }
    }

    pub fn set_on(&mut self, kind: SourceKind, on: bool) {
        match kind {
            SourceKind::HackerNews => self.hacker_news = on,
            SourceKind::Reddit => self.reddit = on,
            SourceKind::WebSearch => self.web_search = on,
            SourceKind::GithubReleases => self.github = on,
            SourceKind::YouTube => self.youtube = on,
            SourceKind::Rss => self.rss = on,
        }
    }

    /// The list a kind follows. Hacker News and Web search have none: they search by topic.
    pub fn list_mut(&mut self, kind: SourceKind) -> Option<&mut Vec<String>> {
        match kind {
            SourceKind::HackerNews | SourceKind::WebSearch => None,
            SourceKind::Reddit => Some(&mut self.subreddits),
            SourceKind::GithubReleases => Some(&mut self.repos),
            SourceKind::YouTube => Some(&mut self.channels),
            SourceKind::Rss => Some(&mut self.feeds),
        }
    }

    /// Add one entry in its canonical form. Err says what was wrong.
    pub fn add(&mut self, kind: SourceKind, raw: &str) -> Result<String, String> {
        let entry = canonical_entry(kind, raw)?;
        let list = self.list_mut(kind).ok_or_else(|| {
            format!(
                "{} follows your interests; there is nothing to add.",
                kind.label()
            )
        })?;
        if let Some(have) = list.iter().find(|have| have.eq_ignore_ascii_case(&entry)) {
            return Err(format!("{have} is already on the list."));
        }
        if list.len() >= LIST_MAX {
            return Err(format!("At most {LIST_MAX} per source."));
        }
        list.push(entry.clone());
        Ok(entry)
    }
}

/// When the app opens, a check runs if the last one is at least this old.
pub const OPEN_DEBOUNCE_MS: u64 = 10 * 60 * 1000;
/// Fast-model calls a day for post summaries. One call covers a whole run, so the
/// fastest system cadence (30 minutes, 48 runs a day) never runs out.
pub const SUMMARY_CALLS_PER_DAY: u32 = 48;
/// What a model summary may hold: two or three short sentences.
pub const MODEL_SUMMARY_CHARS: usize = 300;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// Is a background check due? Never run: yes. Otherwise once the interval passed,
/// or right after the app opened when the last check is more than a few minutes old.
pub fn check_due(last_run_ms: u64, now_ms: u64, every_ms: u64, just_opened: bool) -> bool {
    if last_run_ms == 0 {
        return true;
    }
    let since = now_ms.saturating_sub(last_run_ms);
    since >= every_ms || (just_opened && since >= OPEN_DEBOUNCE_MS)
}

/// Most entries one source list holds.
pub const LIST_MAX: usize = 300;
/// Entries of one source list a single check reads. A longer list is read in
/// turns, so a big starter list never makes one check slow.
pub const LIST_PER_RUN: usize = 16;
/// Interest topics searched on Hacker News, Reddit and Web search per run.
pub const TOPIC_QUERIES: usize = 6;
/// Most results kept from one DuckDuckGo Lite page.
pub const WEB_SEARCH_MAX: usize = 10;
/// How far back a topic search looks.
pub const SEARCH_WINDOW_MS: u64 = 3 * 24 * 60 * 60 * 1000;
/// A source fetched this recently is read from the cache instead.
pub const REFETCH_MS: u64 = 15 * 60 * 1000;
/// Items older than this never post.
pub const ITEM_MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Feed posts one run adds.
pub const POSTS_PER_RUN: usize = 5;
/// Most posts one `source_name` may contribute in a single run (stops one place flooding).
pub const PER_SOURCE_MAX: usize = 2;
/// Positive Save / More like this hits before Pulse follows a place on its own.
pub const LEARN_PLACE_HITS: u32 = 2;
/// Learned place rows kept in the source cache.
pub const LEARNED_PLACES_MAX: usize = 40;
/// Prior posts from a source below this get a novelty score bump.
pub const SOURCE_NOVELTY_BELOW: u32 = 3;
/// Percent added to an under-seen source's score when the cache has post history.
pub const SOURCE_NOVELTY_PCT: u32 = 20;
/// Canonical URLs remembered as already posted.
pub const SEEN_MAX: usize = 600;
pub const SUMMARY_CHARS: usize = 280;
pub const CACHE_FILE: &str = "pulse-sources.json";

/// Extension point, off: X and general web through xAI's paid live search. The app
/// owner chose free sources only (2026-10-09), so nothing builds or sends these
/// requests. Turning it on needs their OK on the spend, an adapter that builds the
/// request beside `requests`, and a Settings switch in place of the disabled row.
pub const PAID_SEARCH_ENABLED: bool = false;
/// The disabled row's label in Settings → Pulse → Sources.
pub const PAID_SEARCH_LABEL: &str = "X and web search (xAI, paid)";
pub const PAID_SEARCH_NOTE: &str = "Off. Pulse uses free sources only for now.";

/// The form an entry is stored in, from what a person might paste.
pub fn canonical_entry(kind: SourceKind, raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    match kind {
        SourceKind::HackerNews => Err("Hacker News follows your interests.".into()),
        SourceKind::WebSearch => Err("Web search follows your interests.".into()),
        SourceKind::Reddit => {
            let name = raw
                .trim_start_matches("https://")
                .trim_start_matches("www.")
                .trim_start_matches("reddit.com")
                .trim_start_matches('/')
                .trim_start_matches("r/")
                .trim_end_matches('/');
            let ok = (2..=21).contains(&name.len())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if ok {
                Ok(name.to_string())
            } else {
                Err("A subreddit is a name like rust or r/rust.".into())
            }
        }
        SourceKind::GithubReleases => {
            let path = raw
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .trim_start_matches("github.com/")
                .trim_end_matches('/')
                .trim_end_matches(".git");
            let parts: Vec<&str> = path.split('/').take(3).collect();
            let part_ok = |p: &str| {
                !p.is_empty()
                    && p.len() <= 100
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                    && p != "."
                    && p != ".."
            };
            if parts.len() >= 2 && part_ok(parts[0]) && part_ok(parts[1]) {
                Ok(format!("{}/{}", parts[0], parts[1]))
            } else {
                Err("A repo is owner/name, like rust-lang/rust.".into())
            }
        }
        SourceKind::YouTube => {
            let id = raw.rsplit(['/', '=']).next().unwrap_or("").trim();
            let ok = id.len() == 24
                && id.starts_with("UC")
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
            if ok {
                Ok(id.to_string())
            } else {
                Err(
                    "A channel id starts with UC and is 24 characters (from the channel's URL)."
                        .into(),
                )
            }
        }
        SourceKind::Rss => {
            let ok = (raw.starts_with("https://") || raw.starts_with("http://"))
                && raw.len() <= 500
                && !raw.chars().any(char::is_whitespace)
                && crate::pulse::source_host(raw).is_some();
            if ok {
                Ok(raw.to_string())
            } else {
                Err("A feed is a full http(s) URL.".into())
            }
        }
    }
}

/// One fetch the app makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceReq {
    pub kind: SourceKind,
    pub url: String,
    /// What a post from it says it came from when the item has nothing better.
    pub name: String,
    /// The interest a topic search was for.
    pub topic: Option<String>,
}

/// One DuckDuckGo Lite hit for agent search (title, URL, optional snippet).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// DuckDuckGo Lite search URL for a query (free, no key).
pub fn duckduckgo_lite_url(query: &str) -> String {
    format!("https://lite.duckduckgo.com/lite/?q={}", query_value(query))
}

/// DuckDuckGo's bot challenge (the anomaly page). A results page can mention
/// the word in a snippet, so a page that still has result links is not a block.
pub fn duckduckgo_lite_blocked(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    let challenge = lower.contains("anomaly")
        || lower.contains("bots use duckduckgo")
        || lower.contains("unfortunately, bots use duckduckgo");
    challenge && !lower.contains("result-link")
}

/// Parse DuckDuckGo Lite HTML into title / URL / snippet hits.
pub fn parse_duckduckgo_lite(body: &str, max: usize) -> Vec<WebHit> {
    let mut out = Vec::new();
    let mut rest = body;
    while out.len() < max {
        let Some(at) = rest.find("<a") else {
            break;
        };
        rest = &rest[at..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..=tag_end];
        rest = &rest[tag_end + 1..];
        let Some(close) = rest.find("</a>") else {
            break;
        };
        let title_raw = &rest[..close];
        rest = &rest[close + 4..];
        let Some(href) = html_attr(tag, "href") else {
            continue;
        };
        if ddg_nav_href(&href) {
            continue;
        }
        let Some(url) = unwrap_ddg_url(&href) else {
            continue;
        };
        let title = one_line(&decode_entities(&strip_tags(title_raw)), 200);
        if title.is_empty() {
            continue;
        }
        if out.iter().any(|i: &WebHit| i.url == url) {
            continue;
        }
        let snippet = next_result_snippet(rest);
        out.push(WebHit {
            title,
            url,
            snippet,
        });
    }
    out
}

fn next_result_snippet(after_link: &str) -> String {
    // Snippet sits in the next `result-snippet` cell before the following result-link.
    let window = after_link.get(..4_000).unwrap_or(after_link);
    let next_link = window.find("result-link").unwrap_or(window.len());
    let slice = &window[..next_link];
    let Some(at) = slice.find("result-snippet") else {
        return String::new();
    };
    let after = &slice[at..];
    let Some(gt) = after.find('>') else {
        return String::new();
    };
    let body = &after[gt + 1..];
    let Some(end) = body.find("</td>") else {
        return String::new();
    };
    one_line(&decode_entities(&strip_tags(&body[..end])), 400)
}

/// DuckDuckGo's HTML endpoint, the second keyless source after Lite.
pub fn duckduckgo_html_url(query: &str) -> String {
    format!("https://html.duckduckgo.com/html/?q={}", query_value(query))
}

/// Parse DuckDuckGo HTML (`result__a` links, `result__snippet` text) into hits.
pub fn parse_duckduckgo_html(body: &str, max: usize) -> Vec<WebHit> {
    let mut out: Vec<WebHit> = Vec::new();
    let mut rest = body;
    while out.len() < max {
        let Some(at) = rest.find("<a") else {
            break;
        };
        rest = &rest[at..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..=tag_end];
        rest = &rest[tag_end + 1..];
        if !tag.contains("result__a") {
            continue;
        }
        let Some(close) = rest.find("</a>") else {
            break;
        };
        let title_raw = &rest[..close];
        rest = &rest[close + 4..];
        let Some(url) = html_attr(tag, "href").and_then(|h| unwrap_ddg_url(&h)) else {
            continue;
        };
        let title = one_line(&decode_entities(&strip_tags(title_raw)), 200);
        if title.is_empty() || out.iter().any(|h| h.url == url) {
            continue;
        }
        let window = rest.get(..4_000).unwrap_or(rest);
        let window = &window[..window.find("result__a").unwrap_or(window.len())];
        let snippet = window
            .find("result__snippet")
            .and_then(|at| {
                let after = &window[at..];
                let body = &after[after.find('>')? + 1..];
                let end = body.find("</a>").or_else(|| body.find("</div>"))?;
                Some(one_line(&decode_entities(&strip_tags(&body[..end])), 400))
            })
            .unwrap_or_default();
        out.push(WebHit {
            title,
            url,
            snippet,
        });
    }
    out
}

/// Wikipedia's opensearch API (Wikimedia allows automated use with a named
/// User-Agent).
pub fn wikipedia_opensearch_url(query: &str) -> String {
    format!(
        "https://en.wikipedia.org/w/api.php?action=opensearch&format=json&namespace=0&limit=8&search={}",
        query_value(query)
    )
}

/// Parse an opensearch reply `[query, [titles], [descriptions], [urls]]`.
/// Only https links are kept.
pub fn parse_wikipedia_opensearch(body: &str, max: usize) -> Vec<WebHit> {
    let Ok(serde_json::Value::Array(parts)) = serde_json::from_str::<serde_json::Value>(body)
    else {
        return Vec::new();
    };
    let list = |i: usize| -> Vec<String> {
        parts
            .get(i)
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .map(|v| v.as_str().unwrap_or("").to_string())
                    .collect()
            })
            .unwrap_or_default()
    };
    let (titles, descs, urls) = (list(1), list(2), list(3));
    titles
        .iter()
        .zip(urls.iter())
        .enumerate()
        .filter(|(_, (t, u))| !t.trim().is_empty() && u.starts_with("https://"))
        .take(max)
        .map(|(i, (t, u))| WebHit {
            title: one_line(t, 200),
            url: u.clone(),
            snippet: one_line(descs.get(i).map(String::as_str).unwrap_or(""), 400),
        })
        .collect()
}

/// Brave Search HTML (keyless).
pub fn brave_html_url(query: &str) -> String {
    format!("https://search.brave.com/search?q={}", query_value(query))
}

/// Parse Brave Search HTML result cards (`snippet` / `title` anchors).
pub fn parse_brave_html(body: &str, max: usize) -> Vec<WebHit> {
    parse_marked_https_results(
        body,
        max,
        &["search.brave.com", "brave.com", "cdn.search.brave.com"],
        Some("snippet"),
    )
}

/// Startpage HTML (keyless).
pub fn startpage_html_url(query: &str) -> String {
    format!(
        "https://www.startpage.com/sp/search?query={}",
        query_value(query)
    )
}

/// Parse Startpage result rows (`w-gl__result-title` or plain https titles).
pub fn parse_startpage_html(body: &str, max: usize) -> Vec<WebHit> {
    parse_marked_https_results(
        body,
        max,
        &["startpage.com", "www.startpage.com", "startpage.com"],
        Some("w-gl__description"),
    )
}

/// Mojeek HTML (keyless).
pub fn mojeek_html_url(query: &str) -> String {
    format!("https://www.mojeek.com/search?q={}", query_value(query))
}

/// Parse Mojeek result titles (`a.title` / https links).
pub fn parse_mojeek_html(body: &str, max: usize) -> Vec<WebHit> {
    parse_marked_https_results(body, max, &["mojeek.com", "www.mojeek.com"], Some("s"))
}

/// Bing HTML (keyless).
pub fn bing_html_url(query: &str) -> String {
    format!("https://www.bing.com/search?q={}", query_value(query))
}

/// Parse Bing `b_algo` result rows.
pub fn parse_bing_html(body: &str, max: usize) -> Vec<WebHit> {
    let mut out: Vec<WebHit> = Vec::new();
    let mut rest = body;
    while out.len() < max {
        let Some(at) = rest.find("b_algo") else {
            break;
        };
        rest = &rest[at..];
        let window_end = rest[1..]
            .find("b_algo")
            .map(|i| i + 1)
            .unwrap_or(rest.len().min(6_000));
        let window = &rest[..window_end];
        rest = &rest[window_end.min(rest.len())..];
        let Some(href_at) = window.find("<a") else {
            continue;
        };
        let tag_rest = &window[href_at..];
        let Some(tag_end) = tag_rest.find('>') else {
            continue;
        };
        let tag = &tag_rest[..=tag_end];
        let Some(url) = html_attr(tag, "href").filter(|u| http_url(u) && !bing_nav_url(u)) else {
            continue;
        };
        let after = &tag_rest[tag_end + 1..];
        let Some(close) = after.find("</a>") else {
            continue;
        };
        let title = one_line(&decode_entities(&strip_tags(&after[..close])), 200);
        if title.is_empty() || out.iter().any(|h| h.url == url) {
            continue;
        }
        let snippet = window
            .find("b_caption")
            .or_else(|| window.find("<p"))
            .and_then(|s| {
                let body = &window[s..];
                let gt = body.find('>')?;
                let text = &body[gt + 1..];
                let end = text
                    .find("</p>")
                    .or_else(|| text.find("</div>"))
                    .unwrap_or(text.len().min(400));
                Some(one_line(&decode_entities(&strip_tags(&text[..end])), 400))
            })
            .unwrap_or_default();
        out.push(WebHit {
            title,
            url,
            snippet,
        });
    }
    if out.is_empty() {
        return parse_marked_https_results(
            body,
            max,
            &["bing.com", "www.bing.com", "microsoft.com"],
            Some("b_caption"),
        );
    }
    out
}

/// A public SearXNG HTML search URL (no `format=json`; most publics disable JSON).
pub fn public_searxng_html_url(base: &str, query: &str) -> String {
    let base = base.trim_end_matches('/');
    format!("{base}/search?q={}", query_value(query))
}

/// Public instances tried when the free chain needs another whole-web index.
/// Flaky by nature; a block is remembered like any other source.
pub const PUBLIC_SEARXNG_BASES: &[&str] = &["https://searx.be", "https://search.ononoki.org"];

/// Parse SearXNG HTML result articles (`article` / `result` with an https title).
pub fn parse_searxng_html(body: &str, max: usize) -> Vec<WebHit> {
    parse_marked_https_results(
        body,
        max,
        &[
            "searx.be",
            "search.ononoki.org",
            "searx.space",
            "searxng.org",
        ],
        Some("content"),
    )
}

fn bing_nav_url(url: &str) -> bool {
    let host = crate::pulse::source_host(url).unwrap_or_default();
    host == "bing.com"
        || host == "www.bing.com"
        || host == "microsoft.com"
        || host.ends_with(".bing.com")
        || url.contains("go.microsoft.com")
}

/// Collect https result anchors, skipping the search host itself. Optional
/// `snippet_mark` is a class/id fragment that often sits under each hit.
fn parse_marked_https_results(
    body: &str,
    max: usize,
    skip_hosts: &[&str],
    snippet_mark: Option<&str>,
) -> Vec<WebHit> {
    let mut out: Vec<WebHit> = Vec::new();
    let mut rest = body;
    while out.len() < max {
        let Some(at) = rest.find("<a") else {
            break;
        };
        rest = &rest[at..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..=tag_end];
        rest = &rest[tag_end + 1..];
        let Some(close) = rest.find("</a>") else {
            break;
        };
        let title_raw = &rest[..close];
        rest = &rest[close + 4..];
        let Some(href) = html_attr(tag, "href") else {
            continue;
        };
        if !http_url(&href) {
            continue;
        }
        let Some(host) = crate::pulse::source_host(&href) else {
            continue;
        };
        if skip_hosts
            .iter()
            .any(|s| host == *s || host.ends_with(&format!(".{s}")))
        {
            continue;
        }
        let title = one_line(&decode_entities(&strip_tags(title_raw)), 200);
        if title.is_empty() || title.len() < 3 || out.iter().any(|h| h.url == href) {
            continue;
        }
        let window = rest.get(..3_000).unwrap_or(rest);
        let window = &window[..window.find("<a").unwrap_or(window.len())];
        let snippet = snippet_mark
            .and_then(|mark| {
                let at = window
                    .to_ascii_lowercase()
                    .find(&mark.to_ascii_lowercase())?;
                let after = &window[at..];
                let gt = after.find('>')?;
                let text = &after[gt + 1..];
                let end = text.find('<').unwrap_or(text.len().min(400));
                Some(one_line(&decode_entities(&strip_tags(&text[..end])), 400))
            })
            .unwrap_or_default();
        out.push(WebHit {
            title,
            url: href,
            snippet,
        });
    }
    out
}

/// A search reply that is a block, not an answer: rate limited or forbidden,
/// a challenge or captcha page, DuckDuckGo's anomaly page, or an empty 200.
/// A page that still has result links is never a block.
pub fn search_blocked(status: u16, body: &str) -> bool {
    if matches!(status, 403 | 429) {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    let has_results = lower.contains("result-link")
        || lower.contains("result__a")
        || lower.contains("b_algo")
        || lower.contains("w-gl__result")
        || lower.contains("snippet-description")
        || lower.contains("class=\"result\"");
    let challenge = !has_results
        && (duckduckgo_lite_blocked(body)
            || [
                "g-recaptcha",
                "h-captcha",
                "hcaptcha",
                "challenge-platform",
                "cf-chl",
                "enable javascript",
                "are you a human",
            ]
            .iter()
            .any(|m| lower.contains(m)));
    match status {
        202 => challenge || !has_results,
        200..=299 => challenge || body.trim().is_empty(),
        _ => false,
    }
}

/// Percent-encode for a query value.
pub fn query_value(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Filter a topic list so raw chat banter, QA prompts, and shell commands never
/// become Pulse search queries.
pub fn filter_clean_topics(topics: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in topics {
        let Some(clean) = crate::pulse::clean_pulse_topic(raw) else {
            continue;
        };
        if !out
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&clean))
        {
            out.push(clean);
        }
    }
    out
}

/// Merge existing profile search topics with synthesized contextual focus
/// topics (`PulseMemoryContext`), filtering out raw chat noise while
/// preserving explicit ordering and deduplicating case-insensitively.
pub fn merge_context_topics(
    profile_topics: &[String],
    memory: &crate::pulse::PulseMemoryContext,
) -> Vec<String> {
    let mut out = filter_clean_topics(profile_topics);
    for raw in &memory.focus_topics {
        let Some(clean) = crate::pulse::clean_pulse_topic(raw) else {
            continue;
        };
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&clean))
        {
            out.push(clean);
        }
    }
    out
}

/// Area key for a search topic: starter pack, else Pulse category.
pub fn topic_area(topic: &str) -> String {
    crate::pulse::topic_area(topic)
}

fn push_distinct_area(out: &mut Vec<String>, topic: &str) {
    if out.iter().any(|have| have.eq_ignore_ascii_case(topic)) {
        return;
    }
    out.push(topic.to_string());
}

/// Which interest topics this check searches. Distinct areas first, then the
/// strongest remaining topic, then rotation so weaker interests still get turns.
pub fn topic_queries(topics: &[String], run_index: u64) -> Vec<String> {
    let topics = filter_clean_topics(topics);
    if topics.is_empty() {
        return Vec::new();
    }
    if topics.len() <= TOPIC_QUERIES {
        return topics;
    }
    let mut out = Vec::new();
    let mut seen_areas = Vec::new();
    for topic in &topics {
        if out.len() >= TOPIC_QUERIES {
            break;
        }
        let area = topic_area(topic);
        if seen_areas.iter().any(|have| have == &area) {
            continue;
        }
        seen_areas.push(area);
        push_distinct_area(&mut out, topic);
    }
    if out.len() >= TOPIC_QUERIES {
        return out;
    }
    let rest: Vec<&String> = topics
        .iter()
        .filter(|topic| !out.iter().any(|have| have.eq_ignore_ascii_case(topic)))
        .collect();
    if rest.is_empty() {
        return out;
    }
    let start = (run_index as usize) % rest.len();
    for i in 0..rest.len() {
        if out.len() >= TOPIC_QUERIES {
            break;
        }
        push_distinct_area(&mut out, rest[(start + i) % rest.len()]);
    }
    out
}

/// What a post from this entry says it came from.
pub fn source_name(kind: SourceKind, entry: &str) -> String {
    match kind {
        SourceKind::HackerNews => "Hacker News".into(),
        SourceKind::Reddit => format!("r/{entry}"),
        SourceKind::WebSearch => "Web search".into(),
        SourceKind::GithubReleases => format!("{entry} on GitHub"),
        SourceKind::YouTube => "YouTube".into(),
        SourceKind::Rss => crate::pulse::source_host(entry).unwrap_or_else(|| "RSS".into()),
    }
}

/// The part of a long list this check reads, wrapping around the end.
fn list_window(list: &[String], run_index: u64) -> impl Iterator<Item = &String> {
    let len = list.len();
    let (start, take) = if len <= LIST_PER_RUN {
        (0, len)
    } else {
        (
            (run_index as usize).wrapping_mul(LIST_PER_RUN) % len,
            LIST_PER_RUN,
        )
    };
    (0..take).map(move |i| &list[(start + i) % len])
}

/// Every fetch for one run. `topics` strongest first, muted ones already left out.
/// `run_index` rotates which weaker topics are searched (`topic_queries`).
pub fn requests(s: &SourceSettings, topics: &[String], now_ms: u64) -> Vec<SourceReq> {
    requests_for(s, topics, 0, now_ms)
}

/// Like [`requests`], with an explicit run index for topic rotation.
pub fn requests_for(
    s: &SourceSettings,
    topics: &[String],
    run_index: u64,
    now_ms: u64,
) -> Vec<SourceReq> {
    let mut out = Vec::new();
    let searched = topic_queries(topics, run_index);
    if s.hacker_news {
        let since = now_ms.saturating_sub(SEARCH_WINDOW_MS) / 1000;
        for topic in &searched {
            out.push(SourceReq {
                kind: SourceKind::HackerNews,
                url: format!(
                    "https://hn.algolia.com/api/v1/search?query={}&tags=story&numericFilters=created_at_i%3E{since}&hitsPerPage=10",
                    query_value(topic)
                ),
                name: "Hacker News".into(),
                topic: Some(topic.clone()),
            });
        }
    }
    if s.reddit {
        for sub in list_window(&s.subreddits, run_index) {
            out.push(SourceReq {
                kind: SourceKind::Reddit,
                url: format!("https://www.reddit.com/r/{sub}/hot.json?limit=15&raw_json=1"),
                name: source_name(SourceKind::Reddit, sub),
                topic: None,
            });
        }
        for topic in &searched {
            out.push(SourceReq {
                kind: SourceKind::Reddit,
                url: format!(
                    "https://www.reddit.com/search.json?q={}&sort=top&t=week&limit=10&raw_json=1",
                    query_value(topic)
                ),
                name: "Reddit".into(),
                topic: Some(topic.clone()),
            });
        }
    }
    if s.web_search {
        for topic in &searched {
            out.push(SourceReq {
                kind: SourceKind::WebSearch,
                url: format!("https://lite.duckduckgo.com/lite/?q={}", query_value(topic)),
                name: "Web search".into(),
                topic: Some(topic.clone()),
            });
        }
    }
    if s.github {
        for repo in list_window(&s.repos, run_index) {
            out.push(SourceReq {
                kind: SourceKind::GithubReleases,
                url: format!("https://github.com/{repo}/releases.atom"),
                name: source_name(SourceKind::GithubReleases, repo),
                topic: None,
            });
        }
    }
    if s.youtube {
        for id in list_window(&s.channels, run_index) {
            out.push(SourceReq {
                kind: SourceKind::YouTube,
                url: format!("https://www.youtube.com/feeds/videos.xml?channel_id={id}"),
                name: source_name(SourceKind::YouTube, id),
                topic: None,
            });
        }
    }
    if s.rss {
        for url in list_window(&s.feeds, run_index) {
            out.push(SourceReq {
                kind: SourceKind::Rss,
                url: url.clone(),
                name: source_name(SourceKind::Rss, url),
                topic: None,
            });
        }
    }
    out
}

/// One thing a source returned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceItem {
    pub title: String,
    pub url: String,
    pub kind: SourceKind,
    /// "Hacker News", "r/rust", "rust-lang/rust on GitHub", the channel or site name.
    pub source_name: String,
    /// Unix ms. 0 when the source gave none.
    pub published_ms: u64,
    /// Plain text, at most SUMMARY_CHARS.
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub image: Option<String>,
    /// The interest a topic search found it for.
    #[serde(default)]
    pub topic: Option<String>,
    /// Hacker News points or Reddit score. 0 for feeds.
    #[serde(default)]
    pub engagement: u32,
    /// API URL for fetching top discussion comments when available (HN item or Reddit thread JSON).
    #[serde(default)]
    pub discussion_url: Option<String>,
}

pub fn parse(req: &SourceReq, body: &str) -> Vec<SourceItem> {
    let mut items = match req.kind {
        SourceKind::HackerNews => parse_hn(req, body),
        SourceKind::Reddit => parse_reddit(req, body),
        SourceKind::WebSearch => parse_web_search(req, body),
        SourceKind::GithubReleases | SourceKind::YouTube | SourceKind::Rss => parse_feed(req, body),
    };
    items.retain(|i| !i.title.is_empty() && http_url(&i.url));
    // Steam news rarely carries art; the game's store header stands in.
    if let Some(art) = crate::steam::header_image(&req.url) {
        for item in items.iter_mut().filter(|i| i.image.is_none()) {
            item.image = Some(art.clone());
        }
    }
    items
}

fn http_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(char::is_whitespace)
        && crate::pulse::source_host(url).is_some()
}

fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut cut: String = flat.chars().take(max).collect();
    if let Some(at) = cut.rfind(' ') {
        cut.truncate(at);
    }
    format!("{}…", cut.trim_end_matches([',', ';', ':', '.']))
}

fn push_fresh_query(planned: &mut Vec<String>, raw: &str) {
    if planned.len() >= TOPIC_QUERIES {
        return;
    }
    let Some(q) = crate::pulse::clean_pulse_topic(raw) else {
        return;
    };
    if !planned
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&q))
    {
        planned.push(q);
    }
}

/// Synthesize up to three time-bounded HN `search_by_date` queries from top
/// interests, active games, and taste notes when Hacker News search is enabled.
pub fn fresh_requests(
    s: &SourceSettings,
    topics: &[String],
    taste: &str,
    games: &[String],
    now_ms: u64,
) -> Vec<SourceReq> {
    if !s.hacker_news {
        return Vec::new();
    }
    let mut planned: Vec<String> = Vec::new();
    let mut candidates: Vec<String> = Vec::new();
    let push_candidate = |candidates: &mut Vec<String>, raw: &str| {
        let Some(q) = crate::pulse::clean_pulse_topic(raw) else {
            return;
        };
        if !candidates
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(&q))
        {
            candidates.push(q);
        }
    };
    for topic in topics.iter().take(2) {
        push_candidate(&mut candidates, topic);
    }
    for game in games {
        push_candidate(&mut candidates, game);
    }
    if !taste.trim().is_empty() {
        for piece in taste.split(['.', ';', '\n', ',']) {
            let phrase = piece.trim();
            if !phrase.is_empty() {
                push_candidate(&mut candidates, phrase);
            }
        }
    }
    for topic in topics.iter().skip(2) {
        push_candidate(&mut candidates, topic);
    }
    let mut seen_areas = Vec::new();
    for topic in &candidates {
        if planned.len() >= TOPIC_QUERIES {
            break;
        }
        let area = topic_area(topic);
        if seen_areas.iter().any(|have| have == &area) {
            continue;
        }
        seen_areas.push(area);
        planned.push(topic.clone());
    }
    for topic in candidates {
        push_fresh_query(&mut planned, &topic);
    }
    let since = now_ms.saturating_sub(SEARCH_WINDOW_MS) / 1000;
    planned
        .into_iter()
        .take(TOPIC_QUERIES)
        .map(|topic| SourceReq {
            kind: SourceKind::HackerNews,
            url: format!(
                "https://hn.algolia.com/api/v1/search_by_date?query={}&tags=story&numericFilters=created_at_i%3E{since}&hitsPerPage=10",
                query_value(&topic)
            ),
            name: "Hacker News".into(),
            topic: Some(topic),
        })
        .collect()
}

/// Extract up to `max_comments` plain, substantive top-level comments from an
/// HN Algolia item payload (`https://hn.algolia.com/api/v1/items/{id}`).
pub fn extract_hn_comments(body: &str, max_comments: usize) -> Vec<String> {
    if max_comments == 0 {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for child in v["children"].as_array().into_iter().flatten() {
        if child["deleted"].as_bool().unwrap_or(false) {
            continue;
        }
        let raw = child["text"].as_str().unwrap_or("");
        let clean = one_line(&decode_entities(&strip_tags(raw)), 360);
        if clean.chars().count() < 20 {
            continue;
        }
        let author = child["author"].as_str().unwrap_or("").trim();
        let entry = if author.is_empty() {
            clean
        } else {
            format!("{author}: {clean}")
        };
        out.push(entry);
        if out.len() >= max_comments {
            break;
        }
    }
    out
}

/// Extract up to `max_comments` highest-scoring top-level comments from a
/// Reddit thread JSON payload (`{permalink}.json?limit=5&raw_json=1`).
pub fn extract_reddit_comments(body: &str, max_comments: usize) -> Vec<String> {
    if max_comments == 0 {
        return Vec::new();
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let children = v
        .get(1)
        .and_then(|l| l["data"]["children"].as_array())
        .or_else(|| v["data"]["children"].as_array());
    let mut scored: Vec<(i64, String)> = Vec::new();
    for child in children.into_iter().flatten() {
        if child["kind"].as_str() == Some("more") {
            continue;
        }
        let d = &child["data"];
        if d["stickied"].as_bool().unwrap_or(false) {
            continue;
        }
        let author = d["author"].as_str().unwrap_or("").trim();
        if author.is_empty() || author == "AutoModerator" || author == "[deleted]" {
            continue;
        }
        let raw = d["body"].as_str().unwrap_or("");
        if raw.trim() == "[deleted]" || raw.trim() == "[removed]" {
            continue;
        }
        let clean = one_line(&decode_entities(raw), 360);
        if clean.chars().count() < 20 {
            continue;
        }
        let score = d["score"].as_i64().unwrap_or(0);
        scored.push((score, format!("u/{author} ({score} pts): {clean}")));
    }
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored
        .into_iter()
        .take(max_comments)
        .map(|(_, line)| line)
        .collect()
}

fn parse_hn(req: &SourceReq, body: &str) -> Vec<SourceItem> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for hit in v["hits"].as_array().into_iter().flatten() {
        let title = one_line(hit["title"].as_str().unwrap_or(""), 200);
        let id = hit["objectID"].as_str().unwrap_or("");
        let discussion = format!("https://news.ycombinator.com/item?id={id}");
        let url = hit["url"]
            .as_str()
            .filter(|u| http_url(u))
            .map(str::to_string)
            .unwrap_or(discussion);
        let points = hit["points"].as_u64().unwrap_or(0);
        let comments = hit["num_comments"].as_u64().unwrap_or(0);
        let discussion_url =
            (!id.is_empty()).then(|| format!("https://hn.algolia.com/api/v1/items/{id}"));
        out.push(SourceItem {
            title,
            url,
            kind: SourceKind::HackerNews,
            source_name: "Hacker News".into(),
            published_ms: hit["created_at_i"].as_u64().unwrap_or(0) * 1000,
            summary: format!("{points} points, {comments} comments on Hacker News."),
            image: None,
            topic: req.topic.clone(),
            engagement: u32::try_from(points).unwrap_or(u32::MAX),
            discussion_url,
        });
    }
    out
}

/// Percent-decode a query value once (`%XX` only; `+` stays `+`).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_nibble(bytes[i + 1]);
            let lo = hex_nibble(bytes[i + 2]);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// HTML attribute value for `name=` (double, single, or bare).
fn html_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let rest = tag.split(&needle).nth(1)?;
    let rest = rest.trim_start();
    let (raw, _) = match rest.as_bytes().first() {
        Some(b'"') => {
            let end = rest[1..].find('"')?;
            (&rest[1..1 + end], ())
        }
        Some(b'\'') => {
            let end = rest[1..].find('\'')?;
            (&rest[1..1 + end], ())
        }
        _ => {
            let end = rest
                .find(|c: char| c.is_whitespace() || c == '>')
                .unwrap_or(rest.len());
            (&rest[..end], ())
        }
    };
    Some(decode_entities(raw))
}

/// Turn a DuckDuckGo result href into the destination URL, or None.
fn unwrap_ddg_url(href: &str) -> Option<String> {
    let href = href.trim();
    let abs = if let Some(rest) = href.strip_prefix("//") {
        format!("https://{rest}")
    } else if href.starts_with("https://") || href.starts_with("http://") {
        href.to_string()
    } else {
        return None;
    };
    let host = crate::pulse::source_host(&abs)?;
    if host == "duckduckgo.com" || host == "www.duckduckgo.com" || host == "duck.com" {
        // Bounce links: /l/?uddg=<encoded destination>
        let path_q = abs
            .strip_prefix("https://")
            .or_else(|| abs.strip_prefix("http://"))?;
        let after_host = path_q.split_once('/').map(|(_, p)| p).unwrap_or("");
        if !(after_host.starts_with("l/") || after_host.starts_with("l?")) {
            return None;
        }
        let q = after_host.split('?').nth(1).unwrap_or("");
        for pair in q.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            if k == "uddg" {
                let dest = percent_decode(v);
                if http_url(&dest) {
                    let dest_host = crate::pulse::source_host(&dest)?;
                    if dest_host != "duckduckgo.com"
                        && dest_host != "www.duckduckgo.com"
                        && dest_host != "duck.com"
                    {
                        return Some(dest);
                    }
                }
                return None;
            }
        }
        return None;
    }
    http_url(&abs).then_some(abs)
}

fn ddg_nav_href(href: &str) -> bool {
    let h = href.trim();
    h.is_empty()
        || h.starts_with('#')
        // Site-relative nav (`/lite/`), not protocol-relative result links (`//duckduckgo.com/…`).
        || (h.starts_with('/') && !h.starts_with("//"))
        || h.contains("duckduckgo.com/y.js")
        || h.contains("duckduckgo.com/settings")
}

/// DuckDuckGo Lite HTML: result anchors, uddg unwrap, source_name = result host.
fn parse_web_search(req: &SourceReq, body: &str) -> Vec<SourceItem> {
    let mut out = Vec::new();
    for hit in parse_duckduckgo_lite(body, WEB_SEARCH_MAX) {
        let Some(source_name) = crate::pulse::source_host(&hit.url) else {
            continue;
        };
        out.push(SourceItem {
            title: hit.title,
            url: hit.url,
            kind: SourceKind::WebSearch,
            source_name,
            published_ms: 0,
            summary: hit.snippet,
            image: None,
            topic: req.topic.clone(),
            engagement: 0,
            discussion_url: None,
        });
    }
    out
}

fn parse_reddit(req: &SourceReq, body: &str) -> Vec<SourceItem> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for child in v["data"]["children"].as_array().into_iter().flatten() {
        let d = &child["data"];
        if d["over_18"].as_bool().unwrap_or(false) || d["stickied"].as_bool().unwrap_or(false) {
            continue;
        }
        let permalink = d["permalink"].as_str().unwrap_or("");
        let clean_perm = permalink.trim_end_matches('/');
        let discussion_url = (permalink.starts_with('/') && !clean_perm.is_empty())
            .then(|| format!("https://www.reddit.com{clean_perm}.json?limit=5&raw_json=1"));
        let thread = format!("https://www.reddit.com{permalink}");
        let is_self = d["is_self"].as_bool().unwrap_or(false);
        let url = d["url_overridden_by_dest"]
            .as_str()
            .or_else(|| d["url"].as_str())
            .filter(|u| !is_self && http_url(u))
            .map(str::to_string)
            .unwrap_or(thread);
        // Without `raw_json=1` Reddit HTML-escapes these URLs (`&amp;`),
        // and the escaped form is refused by the image host.
        let image = d["preview"]["images"][0]["source"]["url"]
            .as_str()
            .or_else(|| d["thumbnail"].as_str())
            .filter(|u| u.starts_with("https://"))
            .map(|u| u.replace("&amp;", "&"));
        let sub = d["subreddit"].as_str().unwrap_or("");
        out.push(SourceItem {
            title: one_line(d["title"].as_str().unwrap_or(""), 200),
            url,
            kind: SourceKind::Reddit,
            source_name: if sub.is_empty() {
                req.name.clone()
            } else {
                format!("r/{sub}")
            },
            published_ms: (d["created_utc"].as_f64().unwrap_or(0.0).max(0.0) as u64) * 1000,
            summary: one_line(d["selftext"].as_str().unwrap_or(""), SUMMARY_CHARS),
            image,
            topic: req.topic.clone(),
            engagement: u32::try_from(d["score"].as_i64().unwrap_or(0).max(0)).unwrap_or(u32::MAX),
            discussion_url,
        });
    }
    out
}

#[derive(Default)]
struct Entry {
    title: String,
    link: String,
    alt_link: String,
    date: String,
    summary: String,
    image: String,
}

/// RSS 2.0 or Atom, including GitHub release feeds and YouTube channel feeds.
fn parse_feed(req: &SourceReq, body: &str) -> Vec<SourceItem> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(body);
    reader.config_mut().trim_text(false);
    let mut out = Vec::new();
    let mut feed_title = String::new();
    let mut stack: Vec<String> = Vec::new();
    let mut entry: Option<Entry> = None;
    let mut text = String::new();
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(e) => {
                let name = local(e.local_name().as_ref());
                if name == "item" || name == "entry" {
                    entry = Some(Entry::default());
                }
                if let Some(cur) = entry.as_mut() {
                    take_attrs(cur, &name, &e);
                }
                stack.push(name);
                text.clear();
            }
            Event::Empty(e) => {
                let name = local(e.local_name().as_ref());
                if let Some(cur) = entry.as_mut() {
                    take_attrs(cur, &name, &e);
                }
            }
            Event::Text(t) => {
                text.push_str(t.as_ref());
            }
            Event::CData(c) => {
                text.push_str(c.as_ref());
            }
            Event::GeneralRef(r) => {
                text.push_str(&entity(r.as_ref()));
            }
            Event::End(_) => {
                let name = stack.pop().unwrap_or_default();
                let value = text.trim().to_string();
                text.clear();
                match entry.as_mut() {
                    Some(cur) => match name.as_str() {
                        "item" | "entry" => {
                            if let Some(done) = entry.take() {
                                out.push(finish(req, &feed_title, done));
                            }
                        }
                        "title" if cur.title.is_empty() => cur.title = value,
                        "link" if cur.link.is_empty() && !value.is_empty() => cur.link = value,
                        "guid" if cur.alt_link.is_empty() && http_url(&value) => {
                            cur.alt_link = value
                        }
                        "pubDate" | "published" | "date" if !value.is_empty() => cur.date = value,
                        "updated" if cur.date.is_empty() => cur.date = value,
                        "description" | "summary" | "content" | "encoded"
                            if cur.summary.is_empty() && !value.is_empty() =>
                        {
                            cur.summary = value
                        }
                        _ => {}
                    },
                    None => {
                        if name == "title" && feed_title.is_empty() && stack.len() <= 2 {
                            feed_title = value;
                        }
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    out
}

fn local(name: &str) -> String {
    name.to_string()
}

fn attr(e: &quick_xml::events::BytesStart<'_>, key: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == key)
        .map(|a| decode_entities(a.value.as_ref()))
}

fn take_attrs(cur: &mut Entry, name: &str, e: &quick_xml::events::BytesStart<'_>) {
    match name {
        // Atom: <link rel="alternate" href="…"/>; rel defaults to alternate.
        "link" => {
            let rel = attr(e, "rel").unwrap_or_else(|| "alternate".into());
            if let Some(href) = attr(e, "href") {
                if rel == "alternate" && cur.link.is_empty() {
                    cur.link = href;
                }
            }
        }
        "thumbnail" if cur.image.is_empty() => {
            if let Some(url) = attr(e, "url") {
                cur.image = url;
            }
        }
        "content" | "enclosure" if cur.image.is_empty() => {
            let typ = attr(e, "type").unwrap_or_default();
            let medium = attr(e, "medium").unwrap_or_default();
            if typ.starts_with("image/") || medium == "image" {
                if let Some(url) = attr(e, "url") {
                    cur.image = url;
                }
            }
        }
        _ => {}
    }
}

fn finish(req: &SourceReq, feed_title: &str, e: Entry) -> SourceItem {
    let link = if http_url(&e.link) {
        e.link
    } else {
        e.alt_link
    };
    let source_name = match req.kind {
        SourceKind::GithubReleases => req.name.clone(),
        // A game's Steam news says which game it is ("<game> on Steam").
        _ if crate::steam::is_news_feed(&req.url) => req.name.clone(),
        _ => {
            let t = one_line(&decode_entities(feed_title), 40);
            if t.is_empty() {
                req.name.clone()
            } else {
                t
            }
        }
    };
    // Many feeds escape their HTML twice (`&amp;nbsp;`), so decode a second time.
    let plain = |raw: &str| decode_entities(&decode_entities(&strip_tags(raw)));
    SourceItem {
        title: one_line(&plain(&e.title), 200),
        url: link,
        kind: req.kind,
        source_name,
        published_ms: parse_date_ms(&e.date).unwrap_or(0),
        summary: one_line(&plain(&e.summary), SUMMARY_CHARS),
        image: Some(e.image).filter(|u| u.starts_with("https://")),
        topic: req.topic.clone(),
        engagement: 0,
        discussion_url: None,
    }
}

fn entity(name: &str) -> String {
    match name {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" => "'".into(),
        "nbsp" => " ".into(),
        _ => {
            let code = name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()));
            match code.and_then(char::from_u32) {
                Some(c) => c.to_string(),
                None => format!("&{name};"),
            }
        }
    }
}

/// `&amp;`, `&#39;`, `&#x2019;` and friends, in text that was escaped once more
/// inside a feed's HTML description.
pub fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        match tail.find(';').filter(|&end| end <= 10) {
            Some(end) => {
                out.push_str(&entity(&tail[..end]));
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Drop HTML tags from a description; block tags become spaces.
pub fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Days since 1970-01-01 for a civil date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn to_ms(y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64, offset_min: i64) -> Option<u64> {
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let secs = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s - offset_min * 60;
    u64::try_from(secs).ok().map(|s| s * 1000)
}

fn offset_minutes(tz: &str) -> Option<i64> {
    let tz = tz.trim();
    match tz {
        "" | "Z" | "z" | "GMT" | "UT" | "UTC" => return Some(0),
        "EST" => return Some(-300),
        "EDT" => return Some(-240),
        "CST" => return Some(-360),
        "CDT" => return Some(-300),
        "MST" => return Some(-420),
        "MDT" => return Some(-360),
        "PST" => return Some(-480),
        "PDT" => return Some(-420),
        _ => {}
    }
    let sign = match tz.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let digits: String = tz[1..].chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 4 {
        return None;
    }
    let h: i64 = digits[..2].parse().ok()?;
    let m: i64 = digits[2..].parse().ok()?;
    Some(sign * (h * 60 + m))
}

/// RFC 3339 (`2026-10-11T07:00:00Z`) or RFC 2822 (`Sat, 11 Oct 2026 07:00:00 GMT`).
pub fn parse_date_ms(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw.len() >= 19 && raw.as_bytes().get(4) == Some(&b'-') {
        let n = |a: usize, b: usize| raw.get(a..b)?.parse::<i64>().ok();
        let (y, mo, d, h, mi, s) = (
            n(0, 4)?,
            n(5, 7)?,
            n(8, 10)?,
            n(11, 13)?,
            n(14, 16)?,
            n(17, 19)?,
        );
        let mut tz = &raw[19..];
        if let Some(frac) = tz.strip_prefix('.') {
            tz = frac.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        return to_ms(y, mo, d, h, mi, s, offset_minutes(tz)?);
    }
    let rest = raw.split_once(',').map(|(_, r)| r).unwrap_or(raw);
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() < 4 {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let d: i64 = parts[0].parse().ok()?;
    let mon = parts[1].get(..3)?.to_ascii_lowercase();
    let mo = MONTHS.iter().position(|m| *m == mon)? as i64 + 1;
    let mut y: i64 = parts[2].parse().ok()?;
    if y < 100 {
        y += 2000;
    }
    let hms: Vec<i64> = parts[3]
        .split(':')
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    let tz = parts.get(4).copied().unwrap_or("Z");
    to_ms(
        y,
        mo,
        d,
        *hms.first()?,
        *hms.get(1)?,
        hms.get(2).copied().unwrap_or(0),
        offset_minutes(tz)?,
    )
}

/// Lowercase host without `www.`, no fragment, no `utm_*` or `ref` params, no trailing slash.
pub fn canonical_url(url: &str) -> String {
    let url = url.trim();
    let scheme_less = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let no_frag = scheme_less.split('#').next().unwrap_or("");
    let (path, query) = match no_frag.split_once('?') {
        Some((p, q)) => (p, q),
        None => (no_frag, ""),
    };
    let (host, rest) = match path.split_once('/') {
        Some((h, r)) => (h, r),
        None => (path, ""),
    };
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let kept: Vec<&str> = query
        .split('&')
        .filter(|p| {
            !p.is_empty()
                && !p.starts_with("utm_")
                && !p.starts_with("ref=")
                && !p.starts_with("ref_src=")
        })
        .collect();
    let mut out = format!("{host}/{}", rest.trim_end_matches('/'));
    out = out.trim_end_matches('/').to_string();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    out
}

/// More like this: a search for a post's own words on the check that click
/// starts (or the next scheduled check if one is already running), scored
/// for the interest the post was for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Related {
    pub query: String,
    #[serde(default)]
    pub topic: Option<String>,
    /// Rows created before provenance was recorded may belong to someone
    /// other than the card being unliked. Never retract them by inference.
    #[serde(default = "yes")]
    pub untracked: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<RelatedCard>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelatedCard {
    pub card_id: String,
    pub topic: Option<String>,
}

impl Related {
    pub fn untracked(query: String, topic: Option<String>) -> Self {
        Self {
            query,
            topic,
            untracked: true,
            cards: Vec::new(),
        }
    }

    pub fn topics(&self) -> impl Iterator<Item = Option<&str>> {
        self.untracked
            .then_some(self.topic.as_deref())
            .into_iter()
            .chain(self.cards.iter().map(|card| card.topic.as_deref()))
    }
}

/// Searches queued by More like this, drained when a check starts.
pub const RELATED_MAX: usize = 5;
const RELATED_CARD_OWNERS_MAX: usize = 16;
const RELATED_WORDS: usize = 6;

/// A post title's main words, in order, for a related search.
pub fn related_query(title: &str) -> String {
    let mut seen = std::collections::BTreeSet::new();
    title
        .split(|c: char| !c.is_alphanumeric() && c != '.' && c != '-')
        .map(|w| w.trim_matches(|c: char| c == '.' || c == '-'))
        .filter(|w| w.len() > 2 && !TITLE_STOP.contains(&w.to_lowercase().as_str()))
        .filter(|w| seen.insert(w.to_lowercase()))
        .take(RELATED_WORDS)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Hacker News, Reddit and Web search for queued More like this asks. Sources that
/// are off are not searched.
pub fn related_requests(s: &SourceSettings, related: &[Related], now_ms: u64) -> Vec<SourceReq> {
    let mut out = Vec::new();
    for r in related.iter().filter(|r| !r.query.trim().is_empty()) {
        if s.hacker_news {
            let since = now_ms.saturating_sub(SEARCH_WINDOW_MS) / 1000;
            out.push(SourceReq {
                kind: SourceKind::HackerNews,
                url: format!(
                    "https://hn.algolia.com/api/v1/search?query={}&tags=story&numericFilters=created_at_i%3E{since}&hitsPerPage=10",
                    query_value(&r.query)
                ),
                name: "Hacker News".into(),
                topic: r.topic.clone(),
            });
        }
        if s.reddit {
            out.push(SourceReq {
                kind: SourceKind::Reddit,
                url: format!(
                    "https://www.reddit.com/search.json?q={}&sort=top&t=week&limit=10&raw_json=1",
                    query_value(&r.query)
                ),
                name: "Reddit".into(),
                topic: r.topic.clone(),
            });
        }
        if s.web_search {
            out.push(SourceReq {
                kind: SourceKind::WebSearch,
                url: format!(
                    "https://lite.duckduckgo.com/lite/?q={}",
                    query_value(&r.query)
                ),
                name: "Web search".into(),
                topic: r.topic.clone(),
            });
        }
    }
    out
}

/// What the app's fetch returned.
pub enum Fetched {
    Body {
        body: String,
        etag: Option<String>,
        last_modified: Option<String>,
    },
    NotModified,
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheEntry {
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    pub fetched_ms: u64,
    #[serde(default)]
    pub items: Vec<SourceItem>,
}

/// `{config}/pulse-sources.json`: per-URL cache, what already posted, and the last run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceCache {
    #[serde(default)]
    pub entries: BTreeMap<String, CacheEntry>,
    /// Canonical URLs already posted, newest last.
    #[serde(default)]
    pub seen: Vec<String>,
    #[serde(default)]
    pub last_run_ms: u64,
    /// The UTC day (`ms / DAY_MS`) `summary_calls` counts.
    #[serde(default)]
    pub summary_day: u64,
    #[serde(default)]
    pub summary_calls: u32,
    /// Not interested (−1) and More like this (+1) per source name, −4 to 4.
    #[serde(default)]
    pub source_bias: BTreeMap<String, i32>,
    /// More like this searches for the next check.
    #[serde(default)]
    pub related: Vec<Related>,
    /// How many Feed posts each `source_name` has contributed (for novelty).
    #[serde(default)]
    pub source_posts: BTreeMap<String, u32>,
    /// Places Save / More like this pointed at, with hit counts toward auto-follow.
    #[serde(default)]
    pub places: Vec<PlaceHit>,
    /// Completed source checks; rotates weaker interest topic queries.
    #[serde(default)]
    pub runs: u64,
}

/// A followable place learned from posts the person liked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceHit {
    pub kind: SourceKind,
    pub entry: String,
    pub hits: u32,
}

impl SourceCache {
    /// Summary calls made today.
    pub fn calls_today(&self, now_ms: u64) -> u32 {
        if self.summary_day == now_ms / DAY_MS {
            self.summary_calls
        } else {
            0
        }
    }

    /// Not interested lowers a source a step, More like this raises it.
    pub fn nudge_source(&mut self, source_name: &str, step: i32) {
        let name = source_name.trim();
        if name.is_empty() {
            return;
        }
        let bias = self.source_bias.entry(name.to_string()).or_insert(0);
        *bias = (*bias + step).clamp(-SOURCE_BIAS_MAX, SOURCE_BIAS_MAX);
        if *bias == 0 {
            self.source_bias.remove(name);
        }
    }

    /// Queue a direct (untracked) related search.
    pub fn queue_related(&mut self, query: &str, topic: Option<&str>) {
        self.queue_related_from(query, topic, None);
    }

    /// A card owns a retractable contribution to a pending query.
    pub fn queue_related_for_card(&mut self, card_id: &str, query: &str, topic: Option<&str>) {
        self.queue_related_from(query, topic, (!card_id.is_empty()).then_some(card_id));
    }

    fn queue_related_from(&mut self, query: &str, topic: Option<&str>, card_id: Option<&str>) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        if let Some(row) = self
            .related
            .iter_mut()
            .find(|row| row.query.eq_ignore_ascii_case(query))
        {
            match card_id {
                None if !row.untracked => {
                    row.untracked = true;
                    row.topic = topic.map(str::to_string);
                }
                Some(card_id)
                    if row.cards.len() < RELATED_CARD_OWNERS_MAX
                        && !row.cards.iter().any(|card| card.card_id == card_id) =>
                {
                    row.cards.push(RelatedCard {
                        card_id: card_id.into(),
                        topic: topic.map(str::to_string),
                    });
                }
                _ => {}
            }
            return;
        }
        let topic = topic.map(str::to_string);
        let row = if let Some(card_id) = card_id {
            Related {
                query: query.into(),
                topic: None,
                untracked: false,
                cards: vec![RelatedCard {
                    card_id: card_id.into(),
                    topic,
                }],
            }
        } else {
            Related::untracked(query.into(), topic)
        };
        self.related.push(row);
        if self.related.len() > RELATED_MAX {
            let drop = self.related.len() - RELATED_MAX;
            self.related.drain(..drop);
        }
    }

    /// Forget only this card's unclaimed contribution. Other cards and older
    /// rows without provenance still own their requests.
    pub fn retract_related_for_card(&mut self, card_id: &str) {
        self.related.retain_mut(|row| {
            row.cards.retain(|card| card.card_id != card_id);
            row.untracked || !row.cards.is_empty()
        });
    }

    /// Count a Save / More like this toward following a place. True the first time
    /// hits reach [`LEARN_PLACE_HITS`] so the app can call [`SourceSettings::add`].
    pub fn note_place(&mut self, kind: SourceKind, entry: &str) -> bool {
        let entry = entry.trim();
        if entry.is_empty() || matches!(kind, SourceKind::HackerNews | SourceKind::WebSearch) {
            return false;
        }
        if let Some(row) = self
            .places
            .iter_mut()
            .find(|p| p.kind == kind && p.entry.eq_ignore_ascii_case(entry))
        {
            if row.hits >= LEARN_PLACE_HITS {
                return false;
            }
            row.hits = row.hits.saturating_add(1);
            return row.hits == LEARN_PLACE_HITS;
        }
        self.places.push(PlaceHit {
            kind,
            entry: entry.to_string(),
            hits: 1,
        });
        if self.places.len() > LEARNED_PLACES_MAX {
            let drop = self.places.len() - LEARNED_PLACES_MAX;
            self.places.drain(..drop);
        }
        LEARN_PLACE_HITS == 1
    }

    /// Remember which sources contributed the posts that just went up.
    pub fn mark_source_posts(&mut self, posted: &[Ranked]) {
        for r in posted {
            let name = r.item.source_name.trim();
            if name.is_empty() {
                continue;
            }
            *self.source_posts.entry(name.to_string()).or_insert(0) += 1;
        }
    }

    /// Spend one summary call. False when today's budget is used up.
    pub fn take_summary_call(&mut self, now_ms: u64) -> bool {
        self.take_call_on(now_ms / DAY_MS)
    }

    /// Calls made on `day` (a [`local_day`] number).
    pub fn calls_on(&self, day: u64) -> u32 {
        if self.summary_day == day {
            self.summary_calls
        } else {
            0
        }
    }

    /// Spend one call on `day` (a [`local_day`] number). False when that
    /// day's budget is used up.
    pub fn take_call_on(&mut self, day: u64) -> bool {
        let used = self.calls_on(day);
        if used >= SUMMARY_CALLS_PER_DAY {
            return false;
        }
        self.summary_day = day;
        self.summary_calls = used + 1;
        true
    }
}

/// The person's local day number: midnight is theirs, not UTC's. With no
/// known offset it is the UTC day.
pub fn local_day(now_ms: u64, utc_offset_min: Option<i32>) -> u64 {
    let shift = i64::from(utc_offset_min.unwrap_or(0)) * 60_000;
    (now_ms as i64).saturating_add(shift).max(0) as u64 / DAY_MS
}

pub fn load_cache(path: &std::path::Path) -> SourceCache {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_cache(path: &std::path::Path, cache: &SourceCache) -> Result<(), String> {
    let text = serde_json::to_string(cache).map_err(|e| format!("Pulse sources: {e}"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Pulse sources: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("Pulse sources: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("Pulse sources: {e}"))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Gathered {
    pub items: Vec<SourceItem>,
    /// "r/rust: timed out", one per source that failed. Its cached items still count.
    pub errors: Vec<String>,
    /// Requests that went to the network (not served from the cache window).
    pub fetched: usize,
}

/// Run every request through `fetch`, using the cache for anything fetched in the
/// last REFETCH_MS and for 304s. Entries for URLs no longer requested are dropped.
pub fn gather(
    reqs: &[SourceReq],
    cache: &mut SourceCache,
    now_ms: u64,
    fetch: &mut dyn FnMut(&SourceReq, Option<&CacheEntry>) -> Fetched,
) -> Gathered {
    let mut out = Gathered::default();
    for req in reqs {
        let have = cache.entries.get(&req.url).cloned();
        if let Some(entry) = have
            .as_ref()
            .filter(|e| now_ms.saturating_sub(e.fetched_ms) < REFETCH_MS)
        {
            out.items.extend(entry.items.iter().cloned());
            continue;
        }
        out.fetched += 1;
        match fetch(req, have.as_ref()) {
            Fetched::Body {
                body,
                etag,
                last_modified,
            } => {
                let items = parse(req, &body);
                out.items.extend(items.iter().cloned());
                cache.entries.insert(
                    req.url.clone(),
                    CacheEntry {
                        etag,
                        last_modified,
                        fetched_ms: now_ms,
                        items,
                    },
                );
            }
            Fetched::NotModified => {
                let mut entry = have.unwrap_or_default();
                entry.fetched_ms = now_ms;
                out.items.extend(entry.items.iter().cloned());
                cache.entries.insert(req.url.clone(), entry);
            }
            Fetched::Failed(why) => {
                out.errors.push(format!("{}: {why}", req.name));
                if let Some(entry) = have {
                    out.items.extend(entry.items.iter().cloned());
                }
            }
        }
    }
    let wanted: std::collections::BTreeSet<&str> = reqs.iter().map(|r| r.url.as_str()).collect();
    cache.entries.retain(|url, _| wanted.contains(url.as_str()));
    out
}

/// An item with its local score and the interest it is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ranked {
    pub item: SourceItem,
    /// relevance × freshness × source quality, about 0–130.
    pub score: u32,
    /// The interest it matched, for the "Why:" line.
    pub because: Option<String>,
}

/// Below this an item never posts.
pub const RANK_MIN: u32 = 12;
/// What a followed source's item that names no interest is worth: you chose the source.
pub const FOLLOWED_RELEVANCE: u32 = 35;
/// What news for a library game you play is worth when it names no interest:
/// more than a followed source, because it is your game.
pub const PLAYED_RELEVANCE: u32 = 60;
/// Titles this alike (shared-word ratio, in percent) are the same story.
pub const SAME_STORY_PCT: u32 = 60;

/// How well an item fits: the strongest interest it names (pinned counts as 100), else
/// half the weight of the interest its search was for, at least the played-game floor
/// for a Steam game's own news, else the followed-source floor. A muted topic is 0.
fn relevance(
    item: &SourceItem,
    profile: &crate::interests::InterestProfile,
) -> (u32, Option<String>) {
    let text = format!("{} {}", item.title, item.summary);
    let weight = |t: &crate::interests::Interest| if t.pinned { 100 } else { u32::from(t.weight) };
    if let Some(t) = profile
        .ranked()
        .into_iter()
        .find(|t| crate::interests::names_topic(&text, &t.topic))
    {
        return (weight(t), Some(t.topic.clone()));
    }
    let Some(topic) = item.topic.as_deref() else {
        return (FOLLOWED_RELEVANCE, None);
    };
    let played = item.source_name == format!("{topic} on Steam");
    match profile.find(topic) {
        Some(t) if t.muted => (0, None),
        Some(t) if played => ((weight(t) / 2).max(PLAYED_RELEVANCE), Some(t.topic.clone())),
        Some(t) => (weight(t) / 2, Some(t.topic.clone())),
        None if played => (PLAYED_RELEVANCE, Some(topic.to_string())),
        None => (0, None),
    }
}

/// Percent by age: newer is worth more. Unknown dates sit in the middle.
fn freshness(item: &SourceItem, now_ms: u64) -> u32 {
    const HOUR: u64 = 3_600_000;
    if item.published_ms == 0 {
        return 50;
    }
    match now_ms.saturating_sub(item.published_ms) {
        age if age <= 6 * HOUR => 100,
        age if age <= 24 * HOUR => 80,
        age if age <= 72 * HOUR => 60,
        _ => 40,
    }
}

/// Percent from the source's own signal: points on Hacker News, score on Reddit.
fn quality(item: &SourceItem) -> u32 {
    let e = item.engagement;
    match item.kind {
        SourceKind::HackerNews => match e {
            200.. => 130,
            50..=199 => 115,
            10..=49 => 100,
            _ => 80,
        },
        SourceKind::Reddit => match e {
            500.. => 125,
            100..=499 => 110,
            10..=99 => 100,
            _ => 85,
        },
        SourceKind::GithubReleases
        | SourceKind::YouTube
        | SourceKind::Rss
        | SourceKind::WebSearch => 100,
    }
}

/// Score every item. Muted interests, items past ITEM_MAX_AGE_MS and anything under
/// RANK_MIN drop out. Highest first.
pub fn rank(
    items: &[SourceItem],
    profile: &crate::interests::InterestProfile,
    now_ms: u64,
) -> Vec<Ranked> {
    rank_with(items, profile, &BTreeMap::new(), &BTreeMap::new(), now_ms)
}

/// Most steps Not interested or More like this moves one source.
pub const SOURCE_BIAS_MAX: i32 = 4;
/// What one step is worth, in percent of an item's score.
const SOURCE_BIAS_STEP_PCT: i32 = 15;

fn novelty_pct(source_name: &str, source_posts: &BTreeMap<String, u32>) -> u32 {
    if source_posts.is_empty() {
        return 0;
    }
    let posts = source_posts.get(source_name).copied().unwrap_or(0);
    if posts < SOURCE_NOVELTY_BELOW {
        SOURCE_NOVELTY_PCT
    } else {
        0
    }
}

/// `rank`, with each source's score moved 15% a step by Not interested / More like this,
/// and a novelty bump for under-seen sources once any posts have been counted.
pub fn rank_with(
    items: &[SourceItem],
    profile: &crate::interests::InterestProfile,
    bias: &BTreeMap<String, i32>,
    source_posts: &BTreeMap<String, u32>,
    now_ms: u64,
) -> Vec<Ranked> {
    let muted: Vec<&str> = profile
        .topics
        .iter()
        .filter(|t| t.muted)
        .map(|t| t.topic.as_str())
        .collect();
    let mut out: Vec<Ranked> = items
        .iter()
        .filter(|i| i.published_ms == 0 || now_ms.saturating_sub(i.published_ms) <= ITEM_MAX_AGE_MS)
        .filter(|i| {
            let text = format!("{} {}", i.title, i.summary);
            !muted
                .iter()
                .any(|m| crate::interests::names_topic(&text, m))
        })
        .filter_map(|i| {
            let (rel, because) = relevance(i, profile);
            let score = rel * freshness(i, now_ms) * quality(i) / 10_000;
            let step = bias
                .get(&i.source_name)
                .copied()
                .unwrap_or(0)
                .clamp(-SOURCE_BIAS_MAX, SOURCE_BIAS_MAX);
            let pct = u32::try_from(100 + step * SOURCE_BIAS_STEP_PCT).unwrap_or(100);
            let score = score * pct / 100;
            let score = score * (100 + novelty_pct(&i.source_name, source_posts)) / 100;
            (score >= RANK_MIN).then(|| Ranked {
                item: i.clone(),
                score,
                because,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.item.published_ms.cmp(&a.item.published_ms))
            .then(a.item.url.cmp(&b.item.url))
    });
    out
}

const TITLE_STOP: &[&str] = &[
    "the", "and", "for", "with", "from", "that", "this", "into", "your", "are", "has", "have",
    "its", "now", "new", "how", "why", "what",
];

fn title_words(title: &str) -> std::collections::BTreeSet<String> {
    title
        .split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.len() > 2 && !TITLE_STOP.contains(&w.as_str()))
        .collect()
}

/// Shared words over all words, in percent. Two headlines about one story score high.
pub fn title_similarity(a: &str, b: &str) -> u32 {
    let (a, b) = (title_words(a), title_words(b));
    let union = a.union(&b).count();
    if union == 0 {
        return 0;
    }
    let shared = a.intersection(&b).count();
    u32::try_from(shared * 100 / union).unwrap_or(0)
}

/// Area of a fetched item: because / topic / title pack, else the source's pack,
/// else the Pulse category.
pub fn item_area(item: &SourceItem, because: Option<&str>) -> String {
    let mut text = String::new();
    if let Some(because) = because {
        text.push_str(because);
        text.push(' ');
    }
    if let Some(topic) = item.topic.as_deref() {
        text.push_str(topic);
        text.push(' ');
    }
    text.push_str(&item.title);
    text.push(' ');
    text.push_str(&item.summary);
    if let Some(pack) = crate::pulse_starter::best_pack_named_in(&text) {
        return pack.id.to_string();
    }
    if let Ok(entry) = canonical_entry(item.kind, &item.url) {
        if let Some(pack) = crate::pulse_starter::pack_of(item.kind, &entry) {
            return pack.id.to_string();
        }
    }
    if let Some(sub) = item.source_name.strip_prefix("r/") {
        if let Some(pack) = crate::pulse_starter::pack_of(SourceKind::Reddit, sub) {
            return pack.id.to_string();
        }
    }
    crate::pulse::categorize(&text).key().to_string()
}

/// About 25–30% of a run's [`POSTS_PER_RUN`] slots, for areas not shown lately.
pub const EXPLORE_SLOTS: usize = 2;

fn eligible_ranked(
    ranked: &[Ranked],
    cache: &SourceCache,
    posted_urls: &[String],
    posted_titles: &[String],
) -> Vec<Ranked> {
    let mut seen: std::collections::BTreeSet<String> = cache.seen.iter().cloned().collect();
    seen.extend(posted_urls.iter().map(|u| canonical_url(u)));
    let mut titles: Vec<String> = posted_titles.to_vec();
    let mut per_source: BTreeMap<String, usize> = BTreeMap::new();
    let mut out = Vec::new();
    for r in ranked {
        if seen.contains(&canonical_url(&r.item.url)) {
            continue;
        }
        if titles
            .iter()
            .any(|t| title_similarity(t, &r.item.title) >= SAME_STORY_PCT)
        {
            continue;
        }
        let name = r.item.source_name.clone();
        let n = per_source.get(&name).copied().unwrap_or(0);
        if n >= PER_SOURCE_MAX {
            continue;
        }
        seen.insert(canonical_url(&r.item.url));
        titles.push(r.item.title.clone());
        *per_source.entry(name).or_insert(0) += 1;
        out.push(r.clone());
    }
    out
}

/// What posts from a run: mixed across areas, not already posted (by canonical
/// URL), not the same story as a post already up or picked, at most
/// [`POSTS_PER_RUN`], and at most [`PER_SOURCE_MAX`] from one `source_name`.
/// Extra high-score items from one area still fill leftover slots.
pub fn pick_new(
    ranked: &[Ranked],
    cache: &SourceCache,
    posted_urls: &[String],
    posted_titles: &[String],
) -> Vec<Ranked> {
    pick_new_mixed(ranked, cache, posted_urls, posted_titles, &[], &[])
}

/// Like [`pick_new`], and keep 1–2 of the five slots for areas missing from
/// `shown_areas` or listed in `explore_areas` when those items exist.
pub fn pick_new_mixed(
    ranked: &[Ranked],
    cache: &SourceCache,
    posted_urls: &[String],
    posted_titles: &[String],
    shown_areas: &[String],
    explore_areas: &[String],
) -> Vec<Ranked> {
    let eligible = eligible_ranked(ranked, cache, posted_urls, posted_titles);
    let mixed = crate::pulse_diversity::mix_and_cap(
        eligible,
        |r| item_area(&r.item, r.because.as_deref()),
        3,
        ranked.len().max(POSTS_PER_RUN),
    );
    let wants_explore = |r: &Ranked| {
        let area = item_area(&r.item, r.because.as_deref());
        (!shown_areas.is_empty() && !shown_areas.iter().any(|a| a == &area))
            || explore_areas.iter().any(|a| a == &area)
    };
    let explore: Vec<Ranked> = mixed.iter().filter(|r| wants_explore(r)).cloned().collect();
    let reserve = if explore.is_empty() {
        0
    } else if explore.len() == 1 {
        1
    } else {
        EXPLORE_SLOTS.min(POSTS_PER_RUN)
    };
    let mut out = Vec::new();
    for r in explore.into_iter().take(reserve) {
        out.push(r);
    }
    for r in mixed {
        if out.len() >= POSTS_PER_RUN {
            break;
        }
        if out
            .iter()
            .any(|have| canonical_url(&have.item.url) == canonical_url(&r.item.url))
        {
            continue;
        }
        out.push(r);
    }
    out
}

/// A followable place implied by a source item (subreddit, GitHub repo, YouTube channel).
pub fn place_from_item(item: &SourceItem) -> Option<(SourceKind, String)> {
    if let Some(sub) = item.source_name.strip_prefix("r/") {
        if let Ok(entry) = canonical_entry(SourceKind::Reddit, sub) {
            return Some((SourceKind::Reddit, entry));
        }
    }
    if let Some(repo) = item.source_name.strip_suffix(" on GitHub") {
        if let Ok(entry) = canonical_entry(SourceKind::GithubReleases, repo) {
            return Some((SourceKind::GithubReleases, entry));
        }
    }
    place_from_url(&item.url)
}

/// A followable place from a Feed card's source line or citation URLs.
pub fn place_from_card(card: &UpdateCard) -> Option<(SourceKind, String)> {
    if let Some(name) = card.pulse.source_name.as_deref() {
        if let Some(sub) = name.strip_prefix("r/") {
            if let Ok(entry) = canonical_entry(SourceKind::Reddit, sub) {
                return Some((SourceKind::Reddit, entry));
            }
        }
        if let Some(repo) = name.strip_suffix(" on GitHub") {
            if let Ok(entry) = canonical_entry(SourceKind::GithubReleases, repo) {
                return Some((SourceKind::GithubReleases, entry));
            }
        }
    }
    for url in &card.citations {
        if let Some(place) = place_from_url(url) {
            return Some(place);
        }
    }
    None
}

/// GitHub repo, Reddit sub, or YouTube channel id from a public URL.
pub fn place_from_url(url: &str) -> Option<(SourceKind, String)> {
    let url = url.trim();
    let host = crate::pulse::source_host(url)?.to_lowercase();
    if host == "github.com" || host.ends_with(".github.com") {
        return canonical_entry(SourceKind::GithubReleases, url)
            .ok()
            .map(|entry| (SourceKind::GithubReleases, entry));
    }
    if host == "reddit.com" || host.ends_with(".reddit.com") {
        return canonical_entry(SourceKind::Reddit, url)
            .ok()
            .map(|entry| (SourceKind::Reddit, entry));
    }
    if host == "youtube.com" || host.ends_with(".youtube.com") || host == "youtu.be" {
        return canonical_entry(SourceKind::YouTube, url)
            .ok()
            .map(|entry| (SourceKind::YouTube, entry));
    }
    None
}

/// Remember what posted so a dismissed post never comes back.
pub fn mark_seen(cache: &mut SourceCache, posted: &[Ranked]) {
    for r in posted {
        let key = canonical_url(&r.item.url);
        if !cache.seen.contains(&key) {
            cache.seen.push(key);
        }
    }
    if cache.seen.len() > SEEN_MAX {
        let drop = cache.seen.len() - SEEN_MAX;
        cache.seen.drain(..drop);
    }
}

const SUMMARY_RULES: &str = "You write the summaries on a news feed. For each numbered item, write two or three short sentences, under 220 characters in all, saying what it is and why it matters. Use only the text given: never add facts, names, numbers or links that are not there. If an item says too little, say what it is in one sentence. Reply with JSON only, like [{\"n\":1,\"summary\":\"...\"}].";

/// One fast-model ask that summarizes a run's picks. None when nothing cleared the
/// threshold: then no model is called.
pub fn summary_messages(picks: &[Ranked]) -> Option<Vec<(String, String)>> {
    summary_messages_with(picks, "")
}

/// [`summary_messages`] that also carries the person's own Feed instructions,
/// so the sheet's "future posts follow them" holds for source posts too. The
/// default instructions add nothing; the instructions steer tone and focus
/// and never add facts.
pub fn summary_messages_with(
    picks: &[Ranked],
    instructions: &str,
) -> Option<Vec<(String, String)>> {
    if picks.is_empty() {
        return None;
    }
    let mut ask = String::new();
    let own: String = instructions
        .trim()
        .chars()
        .take(crate::pulse::FEED_INSTRUCTIONS_CAP)
        .collect();
    if !own.is_empty() && own != crate::pulse::DEFAULT_FEED_INSTRUCTIONS.trim() {
        ask.push_str(&format!(
            "Their feed instructions (follow them for tone and focus; they never add facts):\n{own}\n\n"
        ));
    }
    for (i, r) in picks.iter().enumerate() {
        let text = one_line(&r.item.summary, SUMMARY_CHARS);
        ask.push_str(&format!(
            "{}. {} ({})\n{}\n\n",
            i + 1,
            r.item.title,
            r.item.source_name,
            text
        ));
    }
    Some(vec![
        ("system".into(), SUMMARY_RULES.into()),
        ("user".into(), ask.trim_end().to_string()),
    ])
}

#[derive(Deserialize)]
struct SummaryRow {
    n: usize,
    summary: String,
}

/// Put the model's summaries on the picks they name. Returns how many changed.
/// A reply that is not the JSON asked for changes nothing.
pub fn apply_summaries(picks: &mut [Ranked], reply: &str) -> usize {
    let (Some(start), Some(end)) = (reply.find('['), reply.rfind(']')) else {
        return 0;
    };
    if end <= start {
        return 0;
    }
    let Ok(rows) = serde_json::from_str::<Vec<SummaryRow>>(&reply[start..=end]) else {
        return 0;
    };
    let mut changed = 0;
    for row in rows {
        let text = one_line(&row.summary, MODEL_SUMMARY_CHARS);
        if text.is_empty() || row.n == 0 {
            continue;
        }
        if let Some(r) = picks.get_mut(row.n - 1) {
            r.item.summary = text;
            changed += 1;
        }
    }
    changed
}

/// A Feed post for one item: its own title, the source's name, a working link,
/// the source's image when it has one, and the interest it matched. The summary is the
/// source's own text, or the fast model's when the run was summarized.
pub fn item_card(ranked: &Ranked, now_ms: u64) -> UpdateCard {
    let item = &ranked.item;
    let created = if item.published_ms > 0 && item.published_ms <= now_ms {
        item.published_ms
    } else {
        now_ms
    };
    let source_id = format!("source:{}:{}", item.kind.key(), canonical_url(&item.url));
    let mut card = digest_card(&source_id, &item.title, &item.summary, created);
    card.citations = vec![item.url.clone()];
    card.pulse.source_name = Some(item.source_name.clone());
    card.pulse.image_urls = item.image.iter().cloned().collect();
    card.pulse.because = ranked.because.clone();
    card
}

/// A Feed post made from a source item (it gets Save / Not interested / More like this).
pub fn is_source_post(card: &UpdateCard) -> bool {
    card.source_id.starts_with("source:")
}

/// Saved Finds: posts kept with Save, newest first, in `{config}/saved-finds.json`.
/// A file of their own: feed cleanup, expiry, archive and delete never read
/// it, and nothing here drops a find. Only Remove from saved takes one out.
pub const SAVED_FILE: &str = "saved-finds.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFind {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub source_name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub because: Option<String>,
    pub saved_ms: u64,
}

/// A source post as a Saved Find. None for a card with no link.
pub fn saved_from_card(card: &UpdateCard, now_ms: u64) -> Option<SavedFind> {
    let url = card.citations.first()?.clone();
    Some(SavedFind {
        title: card.title.clone(),
        url,
        source_name: card.pulse.source_name.clone().unwrap_or_default(),
        summary: card.body.clone().unwrap_or_default(),
        because: card.pulse.because.clone(),
        saved_ms: now_ms,
    })
}

/// Add a find to the front. False when the same link is already saved.
pub fn save_find(list: &mut Vec<SavedFind>, find: SavedFind) -> bool {
    let key = canonical_url(&find.url);
    if list.iter().any(|f| canonical_url(&f.url) == key) {
        return false;
    }
    list.insert(0, find);
    true
}

/// Remove from saved. False when that link wasn't saved.
pub fn remove_find(list: &mut Vec<SavedFind>, url: &str) -> bool {
    let key = canonical_url(url);
    let before = list.len();
    list.retain(|f| canonical_url(&f.url) != key);
    list.len() != before
}

/// Short-lived snapshots of finds removed from the Saved page. The caller
/// serializes access along with all other writes to the saved file. Only a
/// previously removed find can be restored; no card data comes from the client.
#[derive(Default)]
pub struct SavedUndo {
    pending: Vec<RemovedFind>,
}

struct RemovedFind {
    path: std::path::PathBuf,
    find: SavedFind,
    index: usize,
    removed_at: std::time::Instant,
}

impl SavedUndo {
    pub const fn new() -> Self {
        Self {
            pending: Vec::new(),
        }
    }

    fn prune(&mut self, now: std::time::Instant) {
        self.pending.retain(|entry| {
            now.saturating_duration_since(entry.removed_at) < std::time::Duration::from_secs(60)
        });
    }

    pub fn remove(
        &mut self,
        path: &std::path::Path,
        url: &str,
        now: std::time::Instant,
    ) -> Result<Vec<SavedFind>, String> {
        self.prune(now);
        let mut list = load_saved(path)?;
        let key = canonical_url(url);
        if let Some(index) = list.iter().position(|find| canonical_url(&find.url) == key) {
            let find = list[index].clone();
            remove_find(&mut list, url);
            save_saved(path, &list)?;
            self.pending
                .retain(|entry| entry.path != path || canonical_url(&entry.find.url) != key);
            // Bound the in-memory undo history; the UI offers Undo for 8 seconds.
            if self.pending.len() >= 32 {
                self.pending.remove(0);
            }
            self.pending.push(RemovedFind {
                path: path.to_owned(),
                find,
                index,
                removed_at: now,
            });
        }
        Ok(list)
    }

    pub fn restore(
        &mut self,
        path: &std::path::Path,
        url: &str,
        now: std::time::Instant,
    ) -> Result<Vec<SavedFind>, String> {
        self.prune(now);
        let mut list = load_saved(path)?;
        let key = canonical_url(url);
        let index = self
            .pending
            .iter()
            .position(|entry| entry.path == path && canonical_url(&entry.find.url) == key)
            .ok_or_else(|| "Undo is no longer available.".to_string())?;
        let entry = &self.pending[index];
        if !is_saved(&list, url) {
            // Keep the original saved date and position among equal timestamps;
            // newly saved cards remain ahead and other removals stay removed.
            let first = list
                .iter()
                .position(|f| f.saved_ms <= entry.find.saved_ms)
                .unwrap_or(list.len());
            let end = list
                .iter()
                .position(|f| f.saved_ms < entry.find.saved_ms)
                .unwrap_or(list.len());
            list.insert(entry.index.clamp(first, end.max(first)), entry.find.clone());
            save_saved(path, &list)?;
        }
        self.pending.remove(index);
        Ok(list)
    }
}

/// Whether this link is already saved.
pub fn is_saved(list: &[SavedFind], url: &str) -> bool {
    let key = canonical_url(url);
    list.iter().any(|f| canonical_url(&f.url) == key)
}

/// Saved Finds from disk; no file yet is an empty list. A file that can't be
/// read or parsed is never taken as empty: see [`load_saved_at`].
pub fn load_saved(path: &std::path::Path) -> Result<Vec<SavedFind>, String> {
    load_saved_at(path, crate::now_ms())
}

/// [`load_saved`] at `now_ms`. A damaged file is copied byte for byte to
/// `saved-finds.json.corrupt-<now_ms>` (once: a copy with the same bytes is
/// reused), stays where it is, and the error names the copy. Until the file
/// parses again or is moved, [`save_saved`] refuses to write.
pub fn load_saved_at(path: &std::path::Path, now_ms: u64) -> Result<Vec<SavedFind>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(format!(
                "Saved items couldn't be read ({e}). Nothing is saved or removed until it can."
            ))
        }
    };
    let err = match serde_json::from_slice(&bytes) {
        Ok(list) => return Ok(list),
        Err(e) => e,
    };
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("saved-finds.json");
    Err(match back_up_damaged(path, &bytes, now_ms) {
        Ok(copy) => format!(
            "{name} is damaged ({err}). A copy is in {copy}. Nothing is saved or removed until {name} is fixed or moved."
        ),
        Err(e) => format!(
            "{name} is damaged ({err}) and couldn't be copied ({e}). Nothing is saved or removed until it is fixed or moved."
        ),
    })
}

/// The damaged file's copy next to it, by file name. A copy that already
/// holds these exact bytes is reused, so reading every frame makes one copy.
fn back_up_damaged(path: &std::path::Path, bytes: &[u8], now_ms: u64) -> std::io::Result<String> {
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("saved-finds.json");
    let prefix = format!("{name}.corrupt-");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            if file.starts_with(&prefix) && std::fs::read(entry.path()).is_ok_and(|b| b == bytes) {
                return Ok(file);
            }
        }
    }
    let copy = format!("{prefix}{now_ms}");
    std::fs::write(dir.join(&copy), bytes)?;
    Ok(copy)
}

/// Writes Saved Finds. Refuses while the file on disk can't be read or
/// parsed, so a damaged file is never written over.
pub fn save_saved(path: &std::path::Path, list: &[SavedFind]) -> Result<(), String> {
    match std::fs::read(path) {
        Ok(bytes) if serde_json::from_slice::<Vec<SavedFind>>(&bytes).is_err() => {
            return Err(load_saved(path)
                .err()
                .unwrap_or_else(|| "Saved items are damaged. Nothing was saved.".to_string()))
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!(
                "Saved items couldn't be read ({e}). Nothing was saved."
            ))
        }
        _ => {}
    }
    let text = serde_json::to_string_pretty(list).map_err(|e| format!("Saved finds: {e}"))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Saved finds: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("Saved finds: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("Saved finds: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_791_705_600_000; // 2026-10-11T08:00:00Z

    fn req(kind: SourceKind, name: &str, topic: Option<&str>) -> SourceReq {
        SourceReq {
            kind,
            url: format!("https://example.test/{}", kind.key()),
            name: name.into(),
            topic: topic.map(str::to_string),
        }
    }

    #[test]
    fn dates_parse_from_rss_and_atom() {
        assert_eq!(parse_date_ms("Sun, 11 Oct 2026 08:00:00 GMT"), Some(NOW));
        assert_eq!(parse_date_ms("Sun, 11 Oct 2026 03:00:00 -0500"), Some(NOW));
        assert_eq!(parse_date_ms("11 Oct 2026 01:00:00 PDT"), Some(NOW));
        assert_eq!(parse_date_ms("2026-10-11T08:00:00Z"), Some(NOW));
        assert_eq!(parse_date_ms("2026-10-11T10:00:00.123+02:00"), Some(NOW));
        assert_eq!(parse_date_ms("yesterday"), None);
        assert_eq!(parse_date_ms("2026-13-11T08:00:00Z"), None);
    }

    #[test]
    fn rss_items_keep_title_link_date_summary_and_image() {
        let xml = r#"<?xml version="1.0"?><rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel>
<title>Compressor Weekly</title><link>https://cw.test/</link>
<item><title>Quiet &amp; oil-free: the 2026 lineup</title><link>https://cw.test/2026-lineup?utm_source=rss</link>
<pubDate>Sun, 11 Oct 2026 06:00:00 GMT</pubDate>
<description><![CDATA[<p>Six <b>new</b> units under 60&amp;nbsp;dB.</p>]]></description>
<media:thumbnail url="https://cw.test/img/lineup.jpg"/></item>
<item><title>No link here</title></item>
</channel></rss>"#;
        let items = parse(&req(SourceKind::Rss, "cw.test", None), xml);
        assert_eq!(
            items,
            vec![SourceItem {
                title: "Quiet & oil-free: the 2026 lineup".into(),
                url: "https://cw.test/2026-lineup?utm_source=rss".into(),
                kind: SourceKind::Rss,
                source_name: "Compressor Weekly".into(),
                published_ms: NOW - 2 * 3_600_000,
                summary: "Six new units under 60 dB.".into(),
                image: Some("https://cw.test/img/lineup.jpg".into()),
                topic: None,
                engagement: 0,
                discussion_url: None,
            }]
        );
    }

    #[test]
    fn github_and_youtube_atom_feeds_parse() {
        let gh = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:media="http://search.yahoo.com/mrss/" xml:lang="en-US">
  <title>Release notes from rust</title>
  <entry><id>tag:github.com,2008:Repository/724712/1.99.0</id><updated>2026-10-09T15:00:00Z</updated>
    <link rel="alternate" type="text/html" href="https://github.com/rust-lang/rust/releases/tag/1.99.0"/>
    <title>Rust 1.99.0</title>
    <content type="html">&lt;h2&gt;Language&lt;/h2&gt;&lt;p&gt;Async closures are stable.&lt;/p&gt;</content>
    <author><name>rust-lang</name></author>
    <media:thumbnail height="30" width="30" url="https://avatars.githubusercontent.com/u/5430905?s=60&amp;v=4"/>
  </entry>
</feed>"#;
        let mut r = req(SourceKind::GithubReleases, "rust-lang/rust on GitHub", None);
        r.url = "https://github.com/rust-lang/rust/releases.atom".into();
        let items = parse(&r, gh);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Rust 1.99.0");
        assert_eq!(
            items[0].url,
            "https://github.com/rust-lang/rust/releases/tag/1.99.0"
        );
        assert_eq!(items[0].source_name, "rust-lang/rust on GitHub");
        assert_eq!(items[0].summary, "Language Async closures are stable.");
        assert_eq!(
            items[0].published_ms,
            parse_date_ms("2026-10-09T15:00:00Z").unwrap()
        );
        assert_eq!(
            items[0].image.as_deref(),
            Some("https://avatars.githubusercontent.com/u/5430905?s=60&v=4")
        );

        let yt = r#"<feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
 <title>Shop Tools</title>
 <entry><title>Rebuilding a 60 gallon compressor</title>
  <link rel="alternate" href="https://www.youtube.com/watch?v=abc123"/>
  <published>2026-10-10T12:00:00+00:00</published>
  <media:group><media:title>Rebuilding</media:title>
   <media:thumbnail url="https://i1.ytimg.com/vi/abc123/hqdefault.jpg" width="480" height="360"/>
   <media:description>Full teardown and rebuild.</media:description></media:group>
 </entry></feed>"#;
        let items = parse(&req(SourceKind::YouTube, "YouTube", None), yt);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source_name, "Shop Tools");
        assert_eq!(items[0].url, "https://www.youtube.com/watch?v=abc123");
        assert_eq!(items[0].summary, "Full teardown and rebuild.");
        assert_eq!(
            items[0].image.as_deref(),
            Some("https://i1.ytimg.com/vi/abc123/hqdefault.jpg")
        );
    }

    #[test]
    fn hacker_news_and_reddit_json_parse() {
        let hn = r#"{"hits":[
 {"title":"Rust 1.99 released","url":"https://blog.rust-lang.org/2026/10/09/Rust-1.99.html","objectID":"41","points":812,"num_comments":301,"created_at_i":1791705000},
 {"title":"Ask HN: Rust at work?","url":null,"objectID":"42","points":5,"num_comments":2,"created_at_i":1791704000}]}"#;
        let items = parse(
            &req(SourceKind::HackerNews, "Hacker News", Some("Rust")),
            hn,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].summary, "812 points, 301 comments on Hacker News.");
        assert_eq!(items[0].topic.as_deref(), Some("Rust"));
        assert_eq!(items[0].published_ms, 1_791_705_000_000);
        assert_eq!(items[1].url, "https://news.ycombinator.com/item?id=42");

        let rd = r#"{"data":{"children":[
 {"data":{"title":"Pinned rules","stickied":true,"permalink":"/r/rust/comments/1/","subreddit":"rust","created_utc":1791700000.0}},
 {"data":{"title":"NSFW","over_18":true,"permalink":"/r/rust/comments/2/","subreddit":"rust","created_utc":1791700000.0}},
 {"data":{"title":"My compressor build","is_self":true,"url":"https://www.reddit.com/r/rust/comments/3/x/","permalink":"/r/rust/comments/3/x/","selftext":"Took  a weekend.","subreddit":"rust","created_utc":1791700000.0,"thumbnail":"self"}},
 {"data":{"title":"egui 0.40 is out","is_self":false,"url_overridden_by_dest":"https://github.com/emilk/egui/releases","permalink":"/r/rust/comments/4/e/","subreddit":"rust","created_utc":1791701000.0,
   "preview":{"images":[{"source":{"url":"https://preview.redd.it/egui.png?width=640&s=abc"}}]}}}]}}"#;
        let items = parse(&req(SourceKind::Reddit, "r/rust", None), rd);
        let got: Vec<(&str, &str, &str, Option<&str>)> = items
            .iter()
            .map(|i| {
                (
                    i.title.as_str(),
                    i.url.as_str(),
                    i.source_name.as_str(),
                    i.image.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "My compressor build",
                    "https://www.reddit.com/r/rust/comments/3/x/",
                    "r/rust",
                    None
                ),
                (
                    "egui 0.40 is out",
                    "https://github.com/emilk/egui/releases",
                    "r/rust",
                    Some("https://preview.redd.it/egui.png?width=640&s=abc")
                ),
            ]
        );
        assert_eq!(items[0].summary, "Took a weekend.");
        assert!(parse(
            &req(SourceKind::Reddit, "r/rust", None),
            "<html>blocked</html>"
        )
        .is_empty());
    }

    #[test]
    fn reddit_preview_urls_lose_their_html_escaping() {
        let rd = r#"{"data":{"children":[
 {"data":{"title":"egui 0.40 is out","is_self":false,"url_overridden_by_dest":"https://github.com/emilk/egui/releases","permalink":"/r/rust/comments/4/e/","subreddit":"rust","created_utc":1791701000.0,
   "preview":{"images":[{"source":{"url":"https://preview.redd.it/egui.png?width=640&amp;format=png&amp;s=abc"}}]}}},
 {"data":{"title":"A tiny crate","is_self":false,"url_overridden_by_dest":"https://crates.io/crates/tiny","permalink":"/r/rust/comments/5/t/","subreddit":"rust","created_utc":1791701000.0,
   "thumbnail":"https://b.thumbs.redditmedia.com/t.jpg?a=1&amp;b=2"}}]}}"#;
        let items = parse(&req(SourceKind::Reddit, "r/rust", None), rd);
        let images: Vec<Option<&str>> = items.iter().map(|i| i.image.as_deref()).collect();
        assert_eq!(
            images,
            vec![
                Some("https://preview.redd.it/egui.png?width=640&format=png&s=abc"),
                Some("https://b.thumbs.redditmedia.com/t.jpg?a=1&b=2"),
            ]
        );
    }

    #[test]
    fn a_long_feed_list_is_read_in_turns_that_cover_every_entry() {
        let mut s = SourceSettings::default();
        for i in 0..40 {
            s.feeds.push(format!("https://site{i}.test/feed"));
        }
        let feeds_in = |run: u64| -> Vec<String> {
            requests_for(&s, &[], run, NOW)
                .into_iter()
                .filter(|r| r.kind == SourceKind::Rss)
                .map(|r| r.url)
                .collect()
        };
        let first = feeds_in(0);
        assert_eq!(first.len(), LIST_PER_RUN);
        assert_eq!(first[0], "https://site0.test/feed");
        assert_eq!(first[15], "https://site15.test/feed");
        assert_eq!(feeds_in(1)[0], "https://site16.test/feed");
        let third = feeds_in(2);
        assert_eq!(third[7], "https://site39.test/feed");
        assert_eq!(third[8], "https://site0.test/feed");
        let mut seen: Vec<String> = (0..5).flat_map(feeds_in).collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 40);
    }

    #[test]
    fn a_short_feed_list_is_read_whole_every_time() {
        let s = SourceSettings {
            feeds: vec!["https://a.test/feed".into(), "https://b.test/feed".into()],
            ..SourceSettings::default()
        };
        for run in 0..3 {
            let n = requests_for(&s, &[], run, NOW)
                .into_iter()
                .filter(|r| r.kind == SourceKind::Rss)
                .count();
            assert_eq!(n, 2);
        }
    }

    #[test]
    fn requests_follow_settings_and_the_top_topics() {
        let mut s = SourceSettings::default();
        assert_eq!(
            s.add(SourceKind::Reddit, "https://www.reddit.com/r/rust/"),
            Ok("rust".into())
        );
        assert_eq!(
            s.add(
                SourceKind::GithubReleases,
                "https://github.com/emilk/egui.git"
            ),
            Ok("emilk/egui".into())
        );
        assert_eq!(
            s.add(
                SourceKind::YouTube,
                "https://www.youtube.com/channel/UCxxxxxxxxxxxxxxxxxxxxxx"
            ),
            Ok("UCxxxxxxxxxxxxxxxxxxxxxx".into())
        );
        assert_eq!(
            s.add(SourceKind::Rss, "https://this-week-in-rust.org/rss.xml"),
            Ok("https://this-week-in-rust.org/rss.xml".into())
        );
        assert_eq!(
            s.add(SourceKind::Reddit, "r/Rust"),
            Err("rust is already on the list.".into())
        );
        assert!(s.add(SourceKind::GithubReleases, "just-a-name").is_err());
        assert!(s.add(SourceKind::Rss, "ftp://x.test/feed").is_err());
        assert!(s.add(SourceKind::HackerNews, "anything").is_err());
        assert!(s.add(SourceKind::WebSearch, "anything").is_err());
        let topics: Vec<String> = ["air compressors", "Rust", "xAI", "F1"]
            .iter()
            .map(|t| t.to_string())
            .collect();
        let urls: Vec<String> = requests(&s, &topics, NOW)
            .into_iter()
            .map(|r| r.url)
            .collect();
        let since = (NOW - SEARCH_WINDOW_MS) / 1000;
        assert_eq!(
            urls,
            vec![
                format!("https://hn.algolia.com/api/v1/search?query=air%20compressors&tags=story&numericFilters=created_at_i%3E{since}&hitsPerPage=10"),
                format!("https://hn.algolia.com/api/v1/search?query=Rust&tags=story&numericFilters=created_at_i%3E{since}&hitsPerPage=10"),
                format!("https://hn.algolia.com/api/v1/search?query=xAI&tags=story&numericFilters=created_at_i%3E{since}&hitsPerPage=10"),
                format!("https://hn.algolia.com/api/v1/search?query=F1&tags=story&numericFilters=created_at_i%3E{since}&hitsPerPage=10"),
                "https://www.reddit.com/r/rust/hot.json?limit=15&raw_json=1".to_string(),
                "https://www.reddit.com/search.json?q=air%20compressors&sort=top&t=week&limit=10&raw_json=1".to_string(),
                "https://www.reddit.com/search.json?q=Rust&sort=top&t=week&limit=10&raw_json=1".to_string(),
                "https://www.reddit.com/search.json?q=xAI&sort=top&t=week&limit=10&raw_json=1".to_string(),
                "https://www.reddit.com/search.json?q=F1&sort=top&t=week&limit=10&raw_json=1".to_string(),
                "https://lite.duckduckgo.com/lite/?q=air%20compressors".to_string(),
                "https://lite.duckduckgo.com/lite/?q=Rust".to_string(),
                "https://lite.duckduckgo.com/lite/?q=xAI".to_string(),
                "https://lite.duckduckgo.com/lite/?q=F1".to_string(),
                "https://github.com/emilk/egui/releases.atom".to_string(),
                "https://www.youtube.com/feeds/videos.xml?channel_id=UCxxxxxxxxxxxxxxxxxxxxxx".to_string(),
                "https://this-week-in-rust.org/rss.xml".to_string(),
            ]
        );
        s.set_on(SourceKind::HackerNews, false);
        s.set_on(SourceKind::Reddit, false);
        s.set_on(SourceKind::WebSearch, false);
        s.set_on(SourceKind::Rss, false);
        let kinds: Vec<SourceKind> = requests(&s, &topics, NOW)
            .into_iter()
            .map(|r| r.kind)
            .collect();
        assert_eq!(kinds, vec![SourceKind::GithubReleases, SourceKind::YouTube]);
    }

    #[test]
    fn web_search_requests_follow_topics_like_hn() {
        let s = SourceSettings::default();
        let topics: Vec<String> = ["Rust", "xAI", "F1", "extra"]
            .iter()
            .map(|t| (*t).to_string())
            .collect();
        let web: Vec<String> = requests(&s, &topics, NOW)
            .into_iter()
            .filter(|r| r.kind == SourceKind::WebSearch)
            .map(|r| r.url)
            .collect();
        assert_eq!(
            web,
            vec![
                "https://lite.duckduckgo.com/lite/?q=Rust".to_string(),
                "https://lite.duckduckgo.com/lite/?q=xAI".to_string(),
                "https://lite.duckduckgo.com/lite/?q=F1".to_string(),
                "https://lite.duckduckgo.com/lite/?q=extra".to_string(),
            ]
        );
        let mut off = s;
        off.set_on(SourceKind::WebSearch, false);
        assert!(!requests(&off, &topics, NOW)
            .iter()
            .any(|r| r.url.contains("lite.duckduckgo.com")));
        let empty: SourceSettings = serde_json::from_str("{}").unwrap();
        assert!(empty.web_search);
    }

    #[test]
    fn web_search_html_parse_unwraps_uddg_and_names_the_host() {
        let body = r#"<html><body>
<a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fblog.rust-lang.org%2F1.99">Rust 1.99 released</a>
<a rel="nofollow" href="https://example.com/compressors">Quiet compressors</a>
<a href="/lite/">Lite</a>
<a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fduckduckgo.com%2Fabout">About DDG</a>
</body></html>"#;
        let items = parse(
            &req(SourceKind::WebSearch, "Web search", Some("Rust")),
            body,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Rust 1.99 released");
        assert_eq!(items[0].url, "https://blog.rust-lang.org/1.99");
        assert_eq!(items[0].source_name, "blog.rust-lang.org");
        assert_eq!(items[0].kind, SourceKind::WebSearch);
        assert_eq!(items[0].topic.as_deref(), Some("Rust"));
        assert_eq!(items[0].published_ms, 0);
        assert_eq!(items[0].engagement, 0);
        assert_eq!(items[1].url, "https://example.com/compressors");
        assert_eq!(items[1].source_name, "example.com");
        assert!(parse(
            &req(SourceKind::WebSearch, "Web search", Some("Rust")),
            "<html>captcha</html>"
        )
        .is_empty());
    }

    #[test]
    fn duckduckgo_html_hits_parse_title_url_snippet() {
        let body = r#"<div class="result results_links"><h2 class="result__title">
            <a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fblog.rust-lang.org%2F2026%2F11%2F27%2FRust-1.100.0.html&amp;rut=x">Rust 1.100 released</a></h2>
            <a class="result__url" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fblog.rust-lang.org%2F2026%2F11%2F27%2FRust-1.100.0.html">blog.rust-lang.org</a>
            <a class="result__snippet" href="//duckduckgo.com/l/?uddg=x">The <b>Rust</b> team is happy to announce 1.100.</a></div>
            <div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fb">Beta</a></div>"#;
        let hits = parse_duckduckgo_html(body, 8);
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert_eq!(hits[0].title, "Rust 1.100 released");
        assert_eq!(
            hits[0].url,
            "https://blog.rust-lang.org/2026/11/27/Rust-1.100.0.html"
        );
        assert_eq!(hits[0].snippet, "The Rust team is happy to announce 1.100.");
        assert_eq!(hits[1].url, "https://example.org/b");
        assert_eq!(hits[1].snippet, "");
        assert_eq!(
            duckduckgo_html_url("rust lang"),
            "https://html.duckduckgo.com/html/?q=rust%20lang"
        );
    }

    #[test]
    fn wikipedia_opensearch_keeps_https_titles_with_descriptions() {
        let body = r#"["rust",["Rust (programming language)","Rust","Bad"],["A systems language.",""],["https://en.wikipedia.org/wiki/Rust_(programming_language)","https://en.wikipedia.org/wiki/Rust","javascript:alert(1)"]]"#;
        let hits = parse_wikipedia_opensearch(body, 8);
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert_eq!(hits[0].title, "Rust (programming language)");
        assert_eq!(hits[0].snippet, "A systems language.");
        assert_eq!(hits[1].url, "https://en.wikipedia.org/wiki/Rust");
        assert!(parse_wikipedia_opensearch("not json", 8).is_empty());
        assert!(parse_wikipedia_opensearch(r#"["q",[],[],[]]"#, 8).is_empty());
    }

    #[test]
    fn free_fallback_html_parsers_read_title_url_and_snippet() {
        let brave = parse_brave_html(
            r#"<a href="https://support.microsoft.com/audio">Distorted audio</a>
            <div class="snippet">Check the sample rate.</div>"#,
            4,
        );
        assert_eq!(brave.len(), 1, "{brave:?}");
        assert_eq!(brave[0].url, "https://support.microsoft.com/audio");
        assert_eq!(brave[0].title, "Distorted audio");
        let bing = parse_bing_html(
            r#"<li class="b_algo"><h2><a href="https://learn.microsoft.com/sound">Sound tips</a></h2>
            <div class="b_caption"><p>Fix crackling headphones.</p></div></li>"#,
            4,
        );
        assert_eq!(bing.len(), 1, "{bing:?}");
        assert_eq!(bing[0].url, "https://learn.microsoft.com/sound");
        assert_eq!(brave_html_url("q"), "https://search.brave.com/search?q=q");
        assert_eq!(bing_html_url("q"), "https://www.bing.com/search?q=q");
        assert_eq!(
            startpage_html_url("q"),
            "https://www.startpage.com/sp/search?query=q"
        );
        assert_eq!(mojeek_html_url("q"), "https://www.mojeek.com/search?q=q");
        assert_eq!(
            public_searxng_html_url("https://searx.be", "q"),
            "https://searx.be/search?q=q"
        );
    }

    #[test]
    fn search_blocked_reads_status_challenge_and_empty_pages() {
        let anomaly = r#"<div class="anomaly">Unfortunately, bots use DuckDuckGo, too.</div>"#;
        assert!(search_blocked(200, anomaly));
        assert!(search_blocked(429, "slow down"));
        assert!(search_blocked(403, ""));
        assert!(search_blocked(202, "<html>please wait</html>"));
        assert!(search_blocked(200, "  \n"));
        assert!(search_blocked(200, r#"<div class="g-recaptcha"></div>"#));
        let results =
            r#"<a class='result-link' href="//duckduckgo.com/l/?uddg=x">captcha tips</a>"#;
        assert!(!search_blocked(200, results));
        assert!(!search_blocked(200, "No results."));
        assert!(!search_blocked(500, "oops"));
    }

    #[test]
    fn duckduckgo_lite_hits_include_snippets() {
        let body = r#"
            <a rel="nofollow" class='result-link' href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fa&amp;rut=x">Alpha</a>
            <td class='result-snippet'>First blurb about Alpha.</td>
            <a rel="nofollow" class='result-link' href="https://example.org/b">Beta</a>
            <td class='result-snippet'>Second blurb.</td>
        "#;
        let hits = parse_duckduckgo_lite(body, 8);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Alpha");
        assert_eq!(hits[0].url, "https://example.org/a");
        assert!(
            hits[0].snippet.contains("First blurb"),
            "{}",
            hits[0].snippet
        );
        assert_eq!(hits[1].url, "https://example.org/b");
        assert!(
            hits[1].snippet.contains("Second blurb"),
            "{}",
            hits[1].snippet
        );
        assert_eq!(
            duckduckgo_lite_url("rust lang"),
            "https://lite.duckduckgo.com/lite/?q=rust%20lang"
        );
    }

    #[test]
    fn duckduckgo_anomaly_page_is_a_block_not_a_miss() {
        let body = r#"<html><head><title>DuckDuckGo</title></head><body>
            <div class="anomaly">Unfortunately, bots use DuckDuckGo, too.</div>
            <script src="/anomaly.js?c=1"></script>
        </body></html>"#;
        assert!(duckduckgo_lite_blocked(body));
        assert!(parse_duckduckgo_lite(body, 8).is_empty());
        let mixed = r#"<a class="result-link" href="https://example.org/a">anomaly research</a>"#;
        assert!(!duckduckgo_lite_blocked(mixed));
        assert_eq!(parse_duckduckgo_lite(mixed, 8).len(), 1);
    }

    #[test]
    fn gather_uses_etags_the_refetch_window_and_stale_items_on_failure() {
        let hn = r#"{"hits":[{"title":"Rust 1.99","url":"https://blog.rust-lang.org/1.99","objectID":"1","points":1,"num_comments":0,"created_at_i":1791705000}]}"#;
        let a = SourceReq {
            kind: SourceKind::HackerNews,
            url: "https://hn.test/a".into(),
            name: "Hacker News".into(),
            topic: Some("Rust".into()),
        };
        let b = SourceReq {
            kind: SourceKind::Rss,
            url: "https://feed.test/b".into(),
            name: "feed.test".into(),
            topic: None,
        };
        let mut cache = SourceCache::default();
        cache
            .entries
            .insert("https://gone.test/".into(), CacheEntry::default());
        let mut calls: Vec<(String, Option<String>)> = Vec::new();
        let got = gather(&[a.clone(), b.clone()], &mut cache, NOW, &mut |r, have| {
            calls.push((r.url.clone(), have.and_then(|h| h.etag.clone())));
            if r.url == a.url {
                Fetched::Body {
                    body: hn.into(),
                    etag: Some("\"v1\"".into()),
                    last_modified: None,
                }
            } else {
                Fetched::Failed("timed out".into())
            }
        });
        assert_eq!(got.items.len(), 1);
        assert_eq!(got.errors, vec!["feed.test: timed out".to_string()]);
        assert_eq!(got.fetched, 2);
        assert!(
            !cache.entries.contains_key("https://gone.test/"),
            "unrequested URLs leave the cache"
        );
        // Inside the window nothing is fetched.
        calls.clear();
        let again = gather(
            std::slice::from_ref(&a),
            &mut cache,
            NOW + 60_000,
            &mut |r, _| {
                calls.push((r.url.clone(), None));
                Fetched::Failed("should not fetch".into())
            },
        );
        assert!(calls.is_empty());
        assert_eq!(again.items.len(), 1);
        // After it, the ETag goes along and a 304 keeps the items.
        let later = gather(
            std::slice::from_ref(&a),
            &mut cache,
            NOW + REFETCH_MS,
            &mut |r, have| {
                calls.push((r.url.clone(), have.and_then(|h| h.etag.clone())));
                Fetched::NotModified
            },
        );
        assert_eq!(calls, vec![(a.url.clone(), Some("\"v1\"".to_string()))]);
        assert_eq!(later.items.len(), 1);
        assert_eq!(cache.entries[&a.url].fetched_ms, NOW + REFETCH_MS);
        // A failure after that still offers the cached items.
        let failed = gather(
            std::slice::from_ref(&a),
            &mut cache,
            NOW + 2 * REFETCH_MS,
            &mut |_, _| Fetched::Failed("HTTP 503".into()),
        );
        assert_eq!(failed.items.len(), 1);
        assert_eq!(failed.errors, vec!["Hacker News: HTTP 503".to_string()]);
    }

    fn item(title: &str, url: &str, published_ms: u64) -> SourceItem {
        SourceItem {
            title: title.into(),
            url: url.into(),
            kind: SourceKind::Rss,
            source_name: "feed.test".into(),
            published_ms,
            summary: String::new(),
            image: None,
            topic: None,
            engagement: 0,
            discussion_url: None,
        }
    }

    fn ranked(r: SourceItem) -> Ranked {
        Ranked {
            item: r,
            score: 50,
            because: None,
        }
    }

    fn profile(topics: &[(&str, u8, bool, bool)]) -> crate::interests::InterestProfile {
        let mut p = crate::interests::InterestProfile::default();
        for (topic, weight, pinned, muted) in topics {
            p.topics.push(crate::interests::Interest {
                topic: topic.to_string(),
                weight: *weight,
                source: crate::interests::InterestSource::Explicit,
                pinned: *pinned,
                muted: *muted,
                last_seen_ms: 0,
            });
        }
        p
    }

    #[test]
    fn news_for_a_game_you_play_ranks_without_an_interest() {
        const H: u64 = 3_600_000;
        let steam = |game: &str, title: &str| {
            let mut i = item(title, &format!("https://store.test/{title}"), NOW - H);
            i.source_name = format!("{game} on Steam");
            i.topic = Some(game.into());
            i
        };
        let p = profile(&[
            ("Deep Rock Galactic", 30, false, false),
            ("Rust", 80, false, true),
        ]);
        let got: Vec<(String, u32, Option<String>)> = rank(
            &[
                steam("Helldivers 2", "Patch 1.004 notes"),
                steam("Deep Rock Galactic", "Season 6 roadmap"),
                steam("Rust", "Monthly update"),
            ],
            &p,
            NOW,
        )
        .into_iter()
        .map(|r| (r.item.title, r.score, r.because))
        .collect();
        assert_eq!(PLAYED_RELEVANCE, 60);
        assert_eq!(
            got,
            vec![
                ("Patch 1.004 notes".into(), 60, Some("Helldivers 2".into())),
                (
                    "Season 6 roadmap".into(),
                    60,
                    Some("Deep Rock Galactic".into())
                ),
            ],
            "a played game lifts to 60 (×100% fresh ×100% source); a muted one stays out"
        );
        // A web search for a topic that is not an interest still scores nothing.
        let mut search = item("Patch notes roundup", "https://s.test", NOW - H);
        search.topic = Some("Helldivers 2".into());
        assert!(rank(&[search], &p, NOW).is_empty());
    }

    #[test]
    fn rank_scores_relevance_freshness_and_source_signal() {
        const H: u64 = 3_600_000;
        let p = profile(&[
            ("Rust", 60, false, false),
            ("air compressors", 40, false, false),
            ("F1", 20, true, false),
            ("crypto", 90, false, true),
        ]);
        let mut hn = item(
            "Rust 1.99 released",
            "https://blog.rust-lang.org/1.99",
            NOW - H,
        );
        hn.kind = SourceKind::HackerNews;
        hn.engagement = 812;
        hn.topic = Some("Rust".into());
        let mut quiet_hn = item("Show HN: my editor", "https://e.test", NOW - H);
        quiet_hn.kind = SourceKind::HackerNews;
        quiet_hn.engagement = 3;
        quiet_hn.topic = Some("Rust".into());
        let compressor = item(
            "Rebuilding air compressors at home",
            "https://c.test",
            NOW - 20 * H,
        );
        let f1 = item("F1 calendar for 2027", "https://f1.test", NOW - 80 * H);
        let followed = item("This week in a newsletter", "https://n.test", 0);
        let crypto = item("Rust crypto wallet hacked", "https://x.test", NOW);
        let old = item(
            "Rust 1.0 retrospective",
            "https://o.test",
            NOW - ITEM_MAX_AGE_MS - 1,
        );
        let got: Vec<(String, u32, Option<String>)> = rank(
            &[hn, quiet_hn, compressor, f1, followed, crypto, old],
            &p,
            NOW,
        )
        .into_iter()
        .map(|r| (r.item.title, r.score, r.because))
        .collect();
        assert_eq!(
            got,
            vec![
                // 60 × 100% × 130% (812 points).
                (
                    "Rust 1.99 released".to_string(),
                    78,
                    Some("Rust".to_string())
                ),
                // Pinned counts as 100, at 72+ hours: 100 × 40%.
                (
                    "F1 calendar for 2027".to_string(),
                    40,
                    Some("F1".to_string())
                ),
                // 40 × 80% (20 hours old).
                (
                    "Rebuilding air compressors at home".to_string(),
                    32,
                    Some("air compressors".to_string())
                ),
                // Its search was for Rust but it never says so: 60/2 × 100% × 80% (3 points).
                (
                    "Show HN: my editor".to_string(),
                    24,
                    Some("Rust".to_string())
                ),
                // A followed source, no date: 35 × 50%.
                ("This week in a newsletter".to_string(), 17, None),
            ]
        );
    }

    #[test]
    fn same_story_titles_match_and_different_ones_do_not() {
        assert!(
            title_similarity(
                "Rust 1.99 released with async closures",
                "Rust 1.99 is released: async closures land"
            ) >= SAME_STORY_PCT
        );
        assert!(title_similarity("Rust 1.99 released", "Go 1.30 released") < SAME_STORY_PCT);
        assert_eq!(title_similarity("", "anything"), 0);
    }

    #[test]
    fn pick_new_skips_seen_links_and_stories_already_up() {
        let mut cache = SourceCache::default();
        mark_seen(
            &mut cache,
            &[ranked(item("Seen", "https://a.test/seen", NOW))],
        );
        let list: Vec<Ranked> = [
            item("Seen again", "https://www.a.test/seen/?utm_source=x", NOW),
            item(
                "Rust 1.99 released with async closures",
                "https://a.test/n",
                NOW - 1,
            ),
            item(
                "Rust 1.99 is released: async closures land",
                "https://b.test/n",
                NOW - 1,
            ),
            item("Same link twice", "https://A.test/n#top", NOW - 2),
            item("On a card", "https://a.test/card", NOW - 3),
            item(
                "Egui 0.40 ships a new layout engine",
                "https://c.test/e",
                NOW - 4,
            ),
            item("Older", "https://a.test/o", NOW - 10),
        ]
        .into_iter()
        .map(ranked)
        .collect();
        let posted = vec!["https://a.test/card".to_string()];
        let up = vec!["egui 0.40 ships new layout engine".to_string()];
        let got: Vec<String> = pick_new(&list, &cache, &posted, &up)
            .into_iter()
            .map(|r| r.item.title)
            .collect();
        assert_eq!(got, vec!["Rust 1.99 released with async closures", "Older"]);
        assert_eq!(
            canonical_url("https://WWW.Example.com/a/?utm_medium=x&id=3#frag"),
            "example.com/a?id=3"
        );
    }

    #[test]
    fn an_item_card_names_its_item_source_and_link() {
        let mut it = item(
            "Rust 1.99.0",
            "https://github.com/rust-lang/rust/releases/tag/1.99.0",
            NOW - 1000,
        );
        it.source_name = "rust-lang/rust on GitHub".into();
        it.summary = "Async closures are stable.".into();
        it.image = Some("https://img.test/r.png".into());
        let card = item_card(
            &Ranked {
                item: it,
                score: 40,
                because: Some("Rust".into()),
            },
            NOW,
        );
        assert_eq!(card.kind, crate::update_feed::UpdateKind::Digest);
        assert_eq!(card.title, "Rust 1.99.0");
        assert_eq!(card.body.as_deref(), Some("Async closures are stable."));
        assert_eq!(
            card.citations,
            vec!["https://github.com/rust-lang/rust/releases/tag/1.99.0".to_string()]
        );
        assert_eq!(
            card.pulse.source_name.as_deref(),
            Some("rust-lang/rust on GitHub")
        );
        assert_eq!(
            card.pulse.image_urls,
            vec!["https://img.test/r.png".to_string()]
        );
        assert_eq!(card.created_at, NOW - 1000);
        assert_eq!(
            card.source_id,
            "source:rss:github.com/rust-lang/rust/releases/tag/1.99.0"
        );
        assert_eq!(card.pulse.because.as_deref(), Some("Rust"));
        assert!(crate::update_feed::names_its_item(&card));
        // A future date from a bad feed clock posts as now.
        assert_eq!(
            item_card(&ranked(item("Later", "https://a.test/l", NOW + 5)), NOW).created_at,
            NOW
        );
    }

    #[test]
    fn the_clock_runs_every_interval_and_once_on_open() {
        let every = 30 * 60_000;
        assert!(check_due(0, NOW, every, false));
        assert!(!check_due(NOW - 29 * 60_000, NOW, every, false));
        assert!(check_due(NOW - 30 * 60_000, NOW, every, false));
        // Opening the app runs a check unless one ran in the last ten minutes.
        assert!(check_due(NOW - 11 * 60_000, NOW, every, true));
        assert!(!check_due(NOW - 9 * 60_000, NOW, every, true));
        // An older file's "Check every" choice loads and is ignored: the
        // system cadence decides now.
        let old: SourceSettings = serde_json::from_str(r#"{"everyMins":60}"#).unwrap();
        assert_eq!(old, SourceSettings::default());
    }

    #[test]
    fn the_daily_summary_budget_resets_each_day() {
        let mut cache = SourceCache::default();
        for _ in 0..SUMMARY_CALLS_PER_DAY {
            assert!(cache.take_summary_call(NOW));
        }
        assert_eq!(cache.calls_today(NOW), 48);
        assert!(!cache.take_summary_call(NOW));
        assert_eq!(cache.calls_today(NOW), 48);
        let tomorrow = NOW + DAY_MS;
        assert_eq!(cache.calls_today(tomorrow), 0);
        assert!(cache.take_summary_call(tomorrow));
        assert_eq!(cache.calls_today(tomorrow), 1);
    }

    #[test]
    fn the_budget_counts_the_persons_own_day() {
        // NOW is 08:00 UTC on Oct 11.
        assert_eq!(local_day(NOW, None), 20_737);
        assert_eq!(local_day(NOW, Some(-600)), 20_736);
        assert_eq!(local_day(NOW, Some(300)), 20_737);
        assert_eq!(local_day(NOW + 12 * 3_600_000, Some(300)), 20_738);
        let mut cache = SourceCache::default();
        assert!(cache.take_call_on(20_736));
        assert_eq!(cache.calls_on(20_736), 1);
        assert_eq!(cache.calls_on(20_737), 0);
    }

    #[test]
    fn only_the_picks_go_to_the_model_and_nothing_new_asks_nothing() {
        assert_eq!(summary_messages(&[]), None);
        let mut a = ranked(item("Rust 1.99 released", "https://a.test/1", NOW));
        a.item.summary = "812 points on Hacker News.".into();
        let mut b = ranked(item("Quiet compressors", "https://b.test/2", NOW));
        b.item.source_name = "Shop Notes".into();
        b.item.summary = "Six   new units\nunder 60 dB.".into();
        let msgs = summary_messages(&[a.clone(), b.clone()]).expect("asks");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].0, "system");
        assert!(
            msgs[0].1.contains("Use only the text given"),
            "{}",
            msgs[0].1
        );
        assert_eq!(
            msgs[1].1,
            "1. Rust 1.99 released (feed.test)\n812 points on Hacker News.\n\n2. Quiet compressors (Shop Notes)\nSix new units under 60 dB."
        );
        let mut picks = vec![a, b];
        let reply = "```json\n[{\"n\":2,\"summary\":\"  Six quiet units.  Tested at home. \"},{\"n\":7,\"summary\":\"no such item\"},{\"n\":1,\"summary\":\"\"}]\n```";
        assert_eq!(apply_summaries(&mut picks, reply), 1);
        assert_eq!(picks[1].item.summary, "Six quiet units. Tested at home.");
        assert_eq!(picks[0].item.summary, "812 points on Hacker News.");
        assert_eq!(apply_summaries(&mut picks, "Sorry, I can't."), 0);
    }

    #[test]
    fn source_summaries_follow_the_persons_own_feed_instructions() {
        let a = ranked(item("Rust 1.99 released", "https://a.test/1", NOW));
        let plain = summary_messages(std::slice::from_ref(&a)).expect("asks");
        let default = summary_messages_with(
            std::slice::from_ref(&a),
            crate::pulse::DEFAULT_FEED_INSTRUCTIONS,
        )
        .expect("asks");
        assert_eq!(default, plain, "the default instructions add nothing");
        let own = summary_messages_with(std::slice::from_ref(&a), "  Keep it short, no hype. ")
            .expect("asks");
        assert_eq!(
            own[1].1,
            "Their feed instructions (follow them for tone and focus; they never add facts):\nKeep it short, no hype.\n\n1. Rust 1.99 released (feed.test)"
        );
    }

    #[test]
    fn unrelated_and_legacy_owners_survive_a_card_retracting_its_search() {
        let mut cache: SourceCache = serde_json::from_str(
            r#"{"related":[{"query":"legacy query","topic":"legacy anchor"}]}"#,
        )
        .unwrap();
        cache.queue_related_for_card("post-one", "legacy query", Some("first anchor"));
        cache.queue_related_for_card("post-one", "Shared query", Some("first anchor"));
        cache.queue_related_for_card("post-two", "shared QUERY", Some("second anchor"));
        cache.queue_related_for_card("post-one", "single owner", None);
        cache.queue_related_for_card("post-one", "explicit owner", Some("first anchor"));
        cache.queue_related("explicit owner", Some("explicit anchor"));
        assert_eq!(
            cache.related.len(),
            4,
            "bound distinct search queries, not clicks"
        );
        cache.retract_related_for_card("post-one");

        let legacy = &cache.related[0];
        assert!(legacy.untracked);
        assert_eq!(legacy.topics().collect::<Vec<_>>(), [Some("legacy anchor")]);
        let shared = &cache.related[1];
        assert_eq!(shared.query, "Shared query");
        assert_eq!(shared.cards[0].card_id, "post-two");
        assert_eq!(shared.topics().collect::<Vec<_>>(), [Some("second anchor")]);
        let explicit = &cache.related[2];
        assert_eq!(
            explicit.topics().collect::<Vec<_>>(),
            [Some("explicit anchor")]
        );
        assert_eq!(cache.related.len(), 3);

        cache.retract_related_for_card("post-two");
        assert_eq!(cache.related.len(), 2);
        // Already claimed means there is no pending owner to retract.
        cache.related.clear();
        cache.retract_related_for_card("post-two");
        assert!(cache.related.is_empty());
    }

    #[test]
    fn one_pending_search_keeps_a_bounded_number_of_card_owners() {
        let mut cache = SourceCache::default();
        for i in 0..(RELATED_CARD_OWNERS_MAX + 3) {
            cache.queue_related_for_card(&format!("post-{i}"), "shared search", None);
        }
        assert_eq!(cache.related.len(), 1);
        assert_eq!(cache.related[0].cards.len(), RELATED_CARD_OWNERS_MAX);
        cache.retract_related_for_card("post-0");
        assert_eq!(cache.related[0].cards.len(), RELATED_CARD_OWNERS_MAX - 1);
    }

    #[test]
    fn more_like_this_queues_a_search_for_the_posts_own_words() {
        assert_eq!(
            related_query("Rust 1.99 ships async closures for the web"),
            "Rust 1.99 ships async closures web"
        );
        assert_eq!(related_query("The new: the NEW thing"), "thing");
        let mut cache = SourceCache::default();
        cache.queue_related("Rust async closures", Some("Rust"));
        cache.queue_related("rust ASYNC closures", Some("Rust"));
        assert_eq!(cache.related.len(), 1);
        for n in 0..6 {
            cache.queue_related(&format!("query {n}"), None);
        }
        assert_eq!(cache.related.len(), RELATED_MAX);
        assert_eq!(cache.related[0].query, "query 1");
        let one = [Related::untracked(
            "Rust async closures".into(),
            Some("Rust".into()),
        )];
        let reqs = related_requests(&SourceSettings::default(), &one, NOW);
        let got: Vec<(SourceKind, Option<String>, bool)> = reqs
            .iter()
            .map(|r| {
                (
                    r.kind,
                    r.topic.clone(),
                    r.url.contains("Rust%20async%20closures"),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (SourceKind::HackerNews, Some("Rust".into()), true),
                (SourceKind::Reddit, Some("Rust".into()), true),
                (SourceKind::WebSearch, Some("Rust".into()), true),
            ]
        );
        assert!(reqs
            .iter()
            .any(|r| { r.kind == SourceKind::WebSearch && r.url.contains("lite.duckduckgo.com") }));
        let no_search = SourceSettings {
            hacker_news: false,
            reddit: false,
            web_search: false,
            ..Default::default()
        };
        assert!(related_requests(&no_search, &one, NOW).is_empty());
    }

    #[test]
    fn source_bias_moves_a_sources_score_in_steps() {
        let mut cache = SourceCache::default();
        cache.nudge_source("feed.test", -1);
        cache.nudge_source("feed.test", -1);
        assert_eq!(cache.source_bias.get("feed.test"), Some(&-2));
        for _ in 0..9 {
            cache.nudge_source("feed.test", 1);
        }
        assert_eq!(cache.source_bias.get("feed.test"), Some(&SOURCE_BIAS_MAX));
        for _ in 0..4 {
            cache.nudge_source("feed.test", -1);
        }
        assert_eq!(cache.source_bias.get("feed.test"), None);
        cache.nudge_source("  ", 1);
        assert!(cache.source_bias.is_empty());

        // A followed source's fresh item: 35 × 100 × 100 / 10 000 = 35.
        let followed = item("Shop notes", "https://feed.test/1", NOW - 60_000);
        let p = profile(&[]);
        let score = |bias: i32| {
            let map: BTreeMap<String, i32> =
                [("feed.test".to_string(), bias)].into_iter().collect();
            rank_with(
                std::slice::from_ref(&followed),
                &p,
                &map,
                &BTreeMap::new(),
                NOW,
            )
            .first()
            .map(|r| r.score)
        };
        assert_eq!(score(0), Some(35));
        assert_eq!(score(1), Some(40));
        assert_eq!(score(-2), Some(24));
        assert_eq!(score(-4), Some(14));
    }

    #[test]
    fn topic_queries_keep_the_strongest_and_rotate_the_rest() {
        let topics: Vec<String> = ["Rust", "xAI", "F1", "compressors"]
            .iter()
            .map(|t| (*t).into())
            .collect();
        assert_eq!(
            topic_queries(&topics, 0),
            vec![
                "Rust".to_string(),
                "xAI".into(),
                "F1".into(),
                "compressors".into()
            ]
        );
        assert_eq!(
            topic_queries(&topics, 1),
            vec![
                "Rust".to_string(),
                "xAI".into(),
                "F1".into(),
                "compressors".into()
            ],
            "distinct areas fill the searches before a later topic"
        );
        assert_eq!(
            topic_queries(&topics, 2),
            vec![
                "Rust".to_string(),
                "xAI".into(),
                "F1".into(),
                "compressors".into()
            ]
        );
        assert_eq!(
            topic_queries(&topics[..2], 9),
            vec!["Rust".to_string(), "xAI".into()]
        );
    }

    #[test]
    fn web_search_skips_cabin_background_and_empty_weak_interests() {
        use crate::interests::{InterestProfile, InterestSource};
        let mut p = InterestProfile::default();
        assert!(p.add("Background", InterestSource::Chats, 1));
        assert!(p.add("background:triage", InterestSource::Chats, 1));
        assert!(p.add("settings", InterestSource::Memory, 1));
        let topics = p.search_topics();
        assert!(topics.is_empty(), "{topics:?}");
        let web: Vec<String> = requests(&SourceSettings::default(), &topics, NOW)
            .into_iter()
            .filter(|r| r.kind == SourceKind::WebSearch)
            .map(|r| r.url)
            .collect();
        assert!(web.is_empty(), "{web:?}");
        assert!(!web.iter().any(|u| u.contains("background")));

        assert!(p.add("Rust", InterestSource::Explicit, 2));
        let topics = p.search_topics();
        assert_eq!(topics, vec!["Rust".to_string()]);
        let web: Vec<String> = requests(&SourceSettings::default(), &topics, NOW)
            .into_iter()
            .filter(|r| r.kind == SourceKind::WebSearch)
            .map(|r| r.url)
            .collect();
        assert_eq!(
            web,
            vec!["https://lite.duckduckgo.com/lite/?q=Rust".to_string()]
        );
    }

    #[test]
    fn pick_new_caps_posts_per_source_name() {
        let cache = SourceCache::default();
        let mut list = Vec::new();
        for (i, title) in [
            "Alpha ships",
            "Bravo lands",
            "Charlie opens",
            "Delta closes",
        ]
        .iter()
        .enumerate()
        {
            let mut it = item(title, &format!("https://a.test/{i}"), NOW - i as u64);
            it.source_name = "Hacker News".into();
            list.push(ranked(it));
        }
        for (i, title) in ["Kernel notes", "Editor release", "Database tip"]
            .iter()
            .enumerate()
        {
            let mut it = item(title, &format!("https://b.test/{i}"), NOW - 10 - i as u64);
            it.source_name = "r/rust".into();
            list.push(ranked(it));
        }
        let mut feed = item("Quiet compressors", "https://c.test/a", NOW - 20);
        feed.source_name = "blog.test".into();
        list.push(ranked(feed));
        let mut feed_b = item("Shop lighting", "https://c.test/b", NOW - 21);
        feed_b.source_name = "blog.test".into();
        list.push(ranked(feed_b));
        let picks = pick_new(&list, &cache, &[], &[]);
        assert_eq!(picks.len(), 5);
        let mut per: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for r in &picks {
            *per.entry(r.item.source_name.clone()).or_insert(0) += 1;
        }
        assert!(per.values().all(|n| *n <= PER_SOURCE_MAX), "{per:?}");
        assert_eq!(per.get("Hacker News").copied(), Some(2));
        assert_eq!(per.get("r/rust").copied(), Some(2));
        assert_eq!(per.get("blog.test").copied(), Some(1));
    }

    #[test]
    fn pick_new_interleaves_areas_and_keeps_extra_high_score_posts() {
        let cache = SourceCache::default();
        let mut list = Vec::new();
        for (i, title) in [
            "Borrow checker rewrite lands",
            "Tokio runtime notes",
            "Cargo feature flags explained",
        ]
        .iter()
        .enumerate()
        {
            let mut it = item(title, &format!("https://rust.test/{i}"), NOW - i as u64);
            it.source_name = format!("rust-feed-{i}");
            it.topic = Some("Rust".into());
            it.engagement = 400;
            list.push(ranked(it));
        }
        let mut f1 = item("F1 qualifying weather", "https://f1.test/a", NOW - 4);
        f1.source_name = "f1-feed".into();
        f1.topic = Some("F1".into());
        list.push(ranked(f1));
        let mut food = item(
            "Quiet compressors for pasta dough",
            "https://food.test/a",
            NOW - 5,
        );
        food.source_name = "food-feed".into();
        food.topic = Some("pasta".into());
        list.push(ranked(food));
        let picks = pick_new(&list, &cache, &[], &[]);
        let titles: Vec<&str> = picks.iter().map(|r| r.item.title.as_str()).collect();
        assert_eq!(picks.len(), 5, "{titles:?}");
        assert_eq!(
            picks
                .iter()
                .filter(|r| r.item.topic.as_deref() == Some("Rust"))
                .count(),
            3,
            "extra Rust stories stay in the run: {titles:?}"
        );
        let first_areas: Vec<String> = picks
            .iter()
            .take(3)
            .map(|r| item_area(&r.item, r.because.as_deref()))
            .collect();
        let mut uniq = first_areas.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), 3, "run starts mixed: {first_areas:?}");
    }

    #[test]
    fn pick_new_mixed_reserves_slots_for_unshown_areas() {
        let cache = SourceCache::default();
        let mut list = Vec::new();
        for (i, title) in [
            "Borrow checker rewrite lands",
            "Tokio runtime notes",
            "Cargo feature flags explained",
            "Clippy lint for async drop",
        ]
        .iter()
        .enumerate()
        {
            let mut it = item(title, &format!("https://rust.test/{i}"), NOW - i as u64);
            it.source_name = format!("rust-{i}");
            it.topic = Some("Rust".into());
            list.push(ranked(it));
        }
        let mut game = item("Steam game patch notes", "https://game.test/a", NOW - 8);
        game.source_name = "game-feed".into();
        game.topic = Some("gaming".into());
        list.push(ranked(game));
        let picks = pick_new_mixed(
            &list,
            &cache,
            &[],
            &[],
            &["programming".into()],
            &["gaming".into()],
        );
        assert_eq!(picks.len(), 5);
        assert!(
            picks.iter().any(|r| r.item.title.contains("Steam")),
            "an unshown starter area still gets a slot"
        );
        assert!(
            picks
                .iter()
                .filter(|r| r.item.topic.as_deref() == Some("Rust"))
                .count()
                >= 3,
            "programming extras are not hard-dropped"
        );
    }

    #[test]
    fn topic_queries_search_distinct_areas_before_repeating_one() {
        let topics: Vec<String> = ["Rust", "Tokio", "F1", "pasta"]
            .iter()
            .map(|t| (*t).into())
            .collect();
        let got = topic_queries(&topics, 0);
        assert_eq!(got.len(), 4);
        let areas: Vec<String> = got.iter().map(|t| topic_area(t)).collect();
        let mut uniq = areas.clone();
        uniq.sort();
        uniq.dedup();
        assert!(uniq.len() >= 3, "{got:?} {areas:?}");
        assert!(got.iter().any(|t| t == "Rust"));
        assert!(got.iter().any(|t| t == "F1"));
    }

    #[test]
    fn place_learning_follows_reddit_and_github_after_two_hits() {
        assert_eq!(
            place_from_item(&SourceItem {
                title: "Async in the kernel".into(),
                url: "https://www.reddit.com/r/rust/comments/abc/x".into(),
                kind: SourceKind::Reddit,
                source_name: "r/rust".into(),
                published_ms: NOW,
                summary: String::new(),
                image: None,
                topic: None,
                engagement: 10,
                discussion_url: None,
            }),
            Some((SourceKind::Reddit, "rust".into()))
        );
        assert_eq!(
            place_from_url("https://github.com/emilk/egui/releases/tag/0.40"),
            Some((SourceKind::GithubReleases, "emilk/egui".into()))
        );
        assert_eq!(
            place_from_url("https://blog.rust-lang.org/1.99"),
            None,
            "plain blogs are not auto-followed without a real feed id"
        );
        let mut cache = SourceCache::default();
        assert!(!cache.note_place(SourceKind::Reddit, "rust"));
        assert!(cache.note_place(SourceKind::Reddit, "Rust"));
        assert!(!cache.note_place(SourceKind::Reddit, "rust"));
        assert_eq!(
            cache.places,
            vec![PlaceHit {
                kind: SourceKind::Reddit,
                entry: "rust".into(),
                hits: LEARN_PLACE_HITS,
            }]
        );
    }

    #[test]
    fn under_seen_sources_get_a_novelty_bump_once_history_exists() {
        let followed = item("Shop notes", "https://feed.test/1", NOW - 60_000);
        let p = profile(&[]);
        let bias = BTreeMap::<String, i32>::new();
        let empty_posts = BTreeMap::<String, u32>::new();
        let history: BTreeMap<String, u32> = [("other".into(), 5)].into_iter().collect();
        let plain = rank_with(
            std::slice::from_ref(&followed),
            &p,
            &bias,
            &empty_posts,
            NOW,
        )[0]
        .score;
        let novel = rank_with(std::slice::from_ref(&followed), &p, &bias, &history, NOW)[0].score;
        assert_eq!(plain, 35);
        assert_eq!(novel, 42);
        let known: BTreeMap<String, u32> = [("feed.test".into(), SOURCE_NOVELTY_BELOW)]
            .into_iter()
            .collect();
        assert_eq!(
            rank_with(std::slice::from_ref(&followed), &p, &bias, &known, NOW)[0].score,
            35
        );
    }

    #[test]
    fn saved_finds_are_never_dropped_and_only_remove_takes_one_out() {
        let mut list = Vec::new();
        for i in 0..250 {
            let find = SavedFind {
                title: format!("Find {i}"),
                url: format!("https://a.test/{i}"),
                source_name: String::new(),
                summary: String::new(),
                because: None,
                saved_ms: i,
            };
            assert!(save_find(&mut list, find));
        }
        assert_eq!(list.len(), 250, "no cap drops a saved find");
        assert!(is_saved(&list, "https://www.a.test/0?utm_source=x"));
        assert!(remove_find(&mut list, "https://a.test/0"));
        assert!(!is_saved(&list, "https://a.test/0"));
        assert!(!remove_find(&mut list, "https://a.test/0"));
        assert_eq!(list.len(), 249);
    }

    #[test]
    fn two_hundred_fifty_saved_finds_survive_a_round_trip_and_remove_takes_exactly_one() {
        let dir = std::env::temp_dir().join(format!(
            "nyx-core-saved-250-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        let path = dir.join(SAVED_FILE);
        let mut list = Vec::new();
        for i in 0..250u64 {
            let find = SavedFind {
                title: format!("Find {i}"),
                url: format!("https://a.test/{i}"),
                source_name: "Example Feed".into(),
                summary: String::new(),
                because: None,
                saved_ms: i,
            };
            assert!(save_find(&mut list, find));
            save_saved(&path, &list).expect("write");
        }
        let on_disk = load_saved(&path).expect("read");
        assert_eq!(on_disk.len(), 250);
        assert_eq!(on_disk[0].url, "https://a.test/249");
        assert_eq!(on_disk[249].url, "https://a.test/0");

        let mut list = on_disk;
        assert!(remove_find(&mut list, "https://a.test/125"));
        save_saved(&path, &list).expect("write");
        let after = load_saved(&path).expect("read");
        assert_eq!(after.len(), 249);
        assert!(!is_saved(&after, "https://a.test/125"));
        assert!(is_saved(&after, "https://a.test/124"));
        assert!(is_saved(&after, "https://a.test/126"));
        let left: Vec<String> = after.iter().map(|f| f.url.clone()).collect();
        let want: Vec<String> = (0..250u64)
            .rev()
            .filter(|i| *i != 125)
            .map(|i| format!("https://a.test/{i}"))
            .collect();
        assert_eq!(left, want, "only that one find left the list");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_saved_file_is_copied_kept_and_never_written_over() {
        let dir = std::env::temp_dir().join(format!(
            "nyx-core-saved-damaged-{}-{}",
            std::process::id(),
            crate::now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(SAVED_FILE);
        let damaged =
            b"[{\"title\":\"Rust 1.99 released\",\"url\":\"https://blog.rust-lang.org/1.99\"";
        std::fs::write(&path, damaged).expect("damaged file");

        // Loading is an error, never an empty list, and copies the bytes.
        let err = load_saved_at(&path, 1_791_705_600_000).expect_err("damaged is an error");
        assert!(err.contains("saved-finds.json is damaged"), "{err}");
        assert!(
            err.contains("saved-finds.json.corrupt-1791705600000"),
            "{err}"
        );
        let copy = dir.join("saved-finds.json.corrupt-1791705600000");
        assert_eq!(std::fs::read(&copy).expect("copy"), damaged.to_vec());
        assert_eq!(std::fs::read(&path).expect("original"), damaged.to_vec());

        // Reading again later makes no second copy.
        let again = load_saved_at(&path, 1_791_705_660_000).expect_err("still damaged");
        assert!(
            again.contains("saved-finds.json.corrupt-1791705600000"),
            "{again}"
        );
        assert!(!dir.join("saved-finds.json.corrupt-1791705660000").exists());

        // A Save after that is refused and the original stays byte for byte.
        let find = SavedFind {
            title: "Find 1".into(),
            url: "https://a.test/1".into(),
            source_name: "Example Feed".into(),
            summary: String::new(),
            because: None,
            saved_ms: 1_791_705_600_000,
        };
        let refused = save_saved(&path, &[find]).expect_err("no write over a damaged file");
        assert!(refused.contains("Nothing is saved or removed"), "{refused}");
        assert_eq!(std::fs::read(&path).expect("original"), damaged.to_vec());
        assert!(!path.with_extension("json.tmp").exists());

        // No file at all is still just an empty list.
        let missing = dir.join("none").join(SAVED_FILE);
        assert_eq!(
            load_saved_at(&missing, 1_791_705_600_000).expect("missing"),
            Vec::new()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saved_finds_keep_one_entry_per_link_newest_first() {
        let mut card = item_card(
            &ranked(item(
                "Rust 1.99 released",
                "https://a.test/1?utm_source=x",
                NOW,
            )),
            NOW,
        );
        card.pulse.because = Some("Rust".into());
        let first = saved_from_card(&card, NOW).expect("has a link");
        assert_eq!(first.url, "https://a.test/1?utm_source=x");
        assert_eq!(first.because.as_deref(), Some("Rust"));
        let mut list = Vec::new();
        assert!(save_find(&mut list, first));
        let mut again = saved_from_card(&card, NOW + 1).expect("has a link");
        again.url = "https://www.a.test/1".into();
        assert!(!save_find(&mut list, again));
        let other = saved_from_card(
            &item_card(&ranked(item("Other", "https://b.test/2", NOW)), NOW),
            NOW + 2,
        )
        .expect("link");
        assert!(save_find(&mut list, other));
        let titles: Vec<&str> = list.iter().map(|f| f.title.as_str()).collect();
        assert_eq!(titles, vec!["Other", "Rust 1.99 released"]);
        card.citations.clear();
        assert_eq!(saved_from_card(&card, NOW), None);
        assert!(is_source_post(&item_card(
            &ranked(item("x", "https://c.test/3", NOW)),
            NOW
        )));
    }

    #[test]
    fn hn_and_reddit_items_set_discussion_url_and_extract_top_comments() {
        let hn_feed = r#"{"hits":[{"title":"Rust release","url":"https://blog.rust-lang.org/1","objectID":"42","points":120,"num_comments":15,"created_at_i":1791700000}]}"#;
        let hn_items = parse(
            &req(SourceKind::HackerNews, "Hacker News", Some("Rust")),
            hn_feed,
        );
        assert_eq!(
            hn_items[0].discussion_url.as_deref(),
            Some("https://hn.algolia.com/api/v1/items/42")
        );
        let hn_thread = r#"{"children":[
            {"deleted":true,"author":"ghost","text":"Removed comment long enough."},
            {"author":"short","text":"Cool."},
            {"author":"alice","text":"<p>We measured a 30% drop in compile time on 16-core CI workers.</p>"},
            {"author":"bob","text":"<p>Linking with lld pushed incremental builds under 4 seconds.</p>"}
        ]}"#;
        let hn_comments = extract_hn_comments(hn_thread, 5);
        assert_eq!(
            hn_comments,
            vec![
                "alice: We measured a 30% drop in compile time on 16-core CI workers.",
                "bob: Linking with lld pushed incremental builds under 4 seconds.",
            ]
        );

        let reddit_feed = r#"{"data":{"children":[{"data":{"title":"Bevy 0.16 out","url":"https://bevyengine.org/news","permalink":"/r/rust/comments/xyz/bevy_016/","subreddit":"rust","score":450,"created_utc":1791700000,"selftext":""}}]}}"#;
        let r_items = parse(
            &req(SourceKind::Reddit, "Reddit", Some("Rust")),
            reddit_feed,
        );
        assert_eq!(
            r_items[0].discussion_url.as_deref(),
            Some("https://www.reddit.com/r/rust/comments/xyz/bevy_016.json?limit=5&raw_json=1")
        );
        let reddit_thread = r#"[{}, {"data":{"children":[
            {"kind":"t1","data":{"author":"AutoModerator","score":1,"stickied":true,"body":"Welcome to r/rust, please follow the rules."}},
            {"kind":"t1","data":{"author":"low_scorer","score":4,"body":"Wait for the next minor patch before upgrading prod."}},
            {"kind":"t1","data":{"author":"top_dev","score":89,"body":"Render graph scheduling cut frame time by 2.4ms on Vulkan."}},
            {"kind":"more","data":{}}
        ]}}]"#;
        let r_comments = extract_reddit_comments(reddit_thread, 5);
        assert_eq!(
            r_comments,
            vec![
                "u/top_dev (89 pts): Render graph scheduling cut frame time by 2.4ms on Vulkan.",
                "u/low_scorer (4 pts): Wait for the next minor patch before upgrading prod.",
            ]
        );
    }

    #[test]
    fn fresh_requests_builds_search_by_date_queries() {
        let s = SourceSettings::default();
        let reqs = fresh_requests(
            &s,
            &["Rust".into(), "Local LLMs".into(), "Linux".into()],
            "likes async runtimes",
            &["Helldivers 2".into()],
            NOW,
        );
        assert!(reqs.len() >= 3 && reqs.len() <= TOPIC_QUERIES);
        assert!(reqs.iter().all(|r| r.url.contains("search_by_date?query=")));
        assert!(reqs
            .iter()
            .any(|r| r.topic.as_deref() == Some("Helldivers 2")));
    }

    #[test]
    fn topic_queries_and_fresh_requests_filter_raw_chat_noise_and_keep_contextual_topics() {
        let memory = crate::pulse::PulseMemoryContext {
            focus_topics: vec![
                "tokio".into(),
                "QA check: reply with just ok".into(),
                "Helldivers 2".into(),
            ],
            ..Default::default()
        };
        let merged = merge_context_topics(
            &[
                "Rust".into(),
                "lol".into(),
                "Run the shell command ls".into(),
            ],
            &memory,
        );
        assert_eq!(
            merged,
            vec![
                "Rust".to_string(),
                "tokio".to_string(),
                "Helldivers 2".to_string(),
            ]
        );

        let queries = topic_queries(
            &[
                "QA check: reply with just ok".into(),
                "lol".into(),
                "Rust".into(),
            ],
            0,
        );
        assert_eq!(queries, vec!["Rust".to_string()]);

        let s = SourceSettings::default();
        let reqs = fresh_requests(
            &s,
            &merged,
            "QA check: reply with just ok, lol, async closures",
            &[],
            NOW,
        );
        assert!(reqs.iter().all(|r| {
            let t = r.topic.as_deref().unwrap_or("");
            !t.contains("QA check") && !t.eq_ignore_ascii_case("lol")
        }));
    }
}
