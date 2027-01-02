//! Cabin-executed `web_search` for OpenRouter and the local model.
//!
//! Default backend is a free keyless chain: DuckDuckGo, then Brave / Startpage /
//! Mojeek / Bing HTML, public SearXNG, Wikipedia, plus a saved SearXNG URL or
//! Brave API key when the user has one. xAI keeps hosted `web_search` /
//! `x_search`; this function tool is stripped from the xAI Responses body when
//! hosted search is on. Offline or a dead chain returns a knowledge-fallback
//! line instead of failing the turn or repeating the same call.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::web_fetch::PageFetch;
use super::ToolOutput;

const MAX_RESULTS: usize = 8;
const CACHE_TTL: Duration = Duration::from_secs(90);
const MIN_GAP: Duration = Duration::from_secs(1);
const QUERY_CAP: usize = 400;
const OFFLINE_MSG: &str =
    "Web search is unavailable (no network or the search host did not answer). Continue without live sources, or try again when online.";

/// How long a source that blocked a search is skipped.
const BLOCK_MEMORY: Duration = Duration::from_secs(600);
/// Every source failed: answer from knowledge; never points at Settings.
const KNOWLEDGE_FALLBACK: &str = "Couldn't search the live web right now (free sources were blocked or empty). Answer from what you already know, clearly labeled as \"couldn't search, here's what usually causes this\". Do not call web_search again with the same query; use web_fetch only when you already have a specific URL.";

/// Where the search settings live, named in the tool's errors.
const SETTINGS_PATH: &str = "Settings → AI models → Web search";
/// A non-http SearXNG URL is refused when saved.
pub const BAD_SEARXNG_URL: &str = "SearXNG URL must start with http:// or https://.";
/// A SearXNG URL whose host or port can't be read, such as port `88888`.
pub const SEARXNG_UNREADABLE: &str = "That SearXNG URL can't be read. Check its port (a number up to 65535) and spelling, like http://192.168.1.5:8888.";
/// A host that can't be a server: a reserved, link-local or multicast IP, or
/// an IPv4 address written in a form only some parsers read.
pub const SEARXNG_BAD_HOST: &str = "That address can't be a SearXNG server. Use its name or a plain IP address, like http://192.168.1.5:8888.";
/// A public-looking name that leads to this computer or the user's network:
/// only a local name or IP reaches the saved-server resolver.
pub const SEARXNG_NAME_PRIVATE: &str = "That name leads to this computer or your own network. Save the server's local name or IP address instead, like http://searx.lan:8888 or http://192.168.1.5:8888.";
/// A local name that leads to an address the saved server may not use.
pub const SEARXNG_BAD_ADDRESS: &str = "The SearXNG server's name leads to an address web search won't dial. For a server on this computer, use http://localhost and its port.";
const SEARXNG_URL_CAP: usize = 512;

/// The backends in the settings list, with their labels.
pub const BACKENDS: [(Backend, &str); 3] = [
    (Backend::DuckDuckGo, "DuckDuckGo Lite (free, no key)"),
    (Backend::Searxng, "SearXNG (self-hosted URL)"),
    (Backend::Brave, "Brave Search (your API key)"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    DuckDuckGo,
    Searxng,
    Brave,
}

impl Backend {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "searxng" | "searx" => Self::Searxng,
            "brave" => Self::Brave,
            _ => Self::DuckDuckGo,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Searxng => "searxng",
            Self::Brave => "brave",
        }
    }

    /// A backend id from the settings list; anything else is `None`.
    pub fn from_id(id: &str) -> Option<Self> {
        BACKENDS.iter().map(|(b, _)| *b).find(|b| b.as_str() == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub backend: Backend,
    pub searxng_url: String,
    pub openrouter_web_search: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            backend: Backend::DuckDuckGo,
            searxng_url: String::new(),
            openrouter_web_search: false,
        }
    }
}

impl Settings {
    pub fn is_default(&self) -> bool {
        self.backend == Backend::DuckDuckGo
            && self.searxng_url.is_empty()
            && !self.openrouter_web_search
    }

    /// Read `webSearch` from `{config}/app.json`. Missing or bad → defaults.
    pub fn load(config_dir: &std::path::Path) -> Self {
        let Ok(map) = nyx_core::app_json::read(config_dir) else {
            return Self::default();
        };
        let ws = map.get("webSearch").cloned().unwrap_or(Value::Null);
        Self {
            backend: Backend::parse(ws.get("backend").and_then(|b| b.as_str()).unwrap_or("")),
            searxng_url: ws
                .get("searxngUrl")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            openrouter_web_search: ws
                .get("openrouterWebSearch")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }
    }

    /// Save to app.json `webSearch` (other keys stay); an empty URL is left out.
    /// Only a new SearXNG URL is checked, so a URL saved by an older version
    /// never blocks picking a backend: the page shows its problem instead.
    pub fn save(&self, config_dir: &std::path::Path) -> Result<(), String> {
        self.save_with(config_dir, &nyx_core::ssrf::public_only_resolve)
    }

    fn save_with(&self, config_dir: &std::path::Path, resolve: Resolve) -> Result<(), String> {
        let url = self.searxng_url.trim();
        if self.backend == Backend::Searxng
            && !url.is_empty()
            && url != Self::load(config_dir).searxng_url
        {
            check_searxng_url(url, resolve)?;
        }
        let mut value = json!({ "backend": self.backend.as_str() });
        if !url.is_empty() {
            value["searxngUrl"] = json!(url);
        }
        if self.openrouter_web_search {
            value["openrouterWebSearch"] = json!(true);
        }
        nyx_core::app_json::patch(config_dir, &[("webSearch", value)])
    }
}

type Resolve<'a> = &'a dyn Fn(&str) -> std::io::Result<Vec<std::net::SocketAddr>>;

/// Why searches can't use this SearXNG URL, from its text alone: http(s), no
/// spaces, at most 512 characters, and a host that can be a server.
pub fn searxng_url_problem(url: &str) -> Option<&'static str> {
    if !(url.starts_with("http://") || url.starts_with("https://"))
        || url.contains(char::is_whitespace)
        || url.chars().count() > SEARXNG_URL_CAP
    {
        return Some(BAD_SEARXNG_URL);
    }
    // A last label of digits (or 0x hex) makes the whole host an IPv4 address
    // in a URL, so `127.1` and `2130706433` are loopback; only plain dotted
    // forms are read here, the rest are refused.
    let typed = nyx_core::offline::url_host(url).unwrap_or_default();
    let typed = typed
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.');
    let last = typed.rsplit('.').next().unwrap_or("");
    let numeric = !last.is_empty()
        && (last.bytes().all(|b| b.is_ascii_digit())
            || last.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x")));
    let host = searxng_host(url);
    if host.is_empty() && !typed.is_empty() {
        return Some(SEARXNG_UNREADABLE);
    }
    let ip = host.parse::<std::net::IpAddr>().ok();
    let bad = host.is_empty()
        || (typed.parse::<std::net::IpAddr>().is_err() && numeric)
        || ip.is_some_and(|ip| nyx_core::ssrf::saved_host_ip_refused(&host, ip));
    bad.then_some(SEARXNG_BAD_HOST)
}

/// A host only reached on this computer or the user's own network: a
/// localhost or local-domain name (`.local`, `.lan`, `.home.arpa`,
/// `.internal`), a Tailscale `.ts.net` name, one label (`nas`, a Docker
/// service), or a loopback, private, carrier-grade NAT or unique-local IP.
/// Searches to it dial only that saved server; any other host stays on the
/// public-only fetch.
fn on_your_network(host: &str) -> bool {
    let ip = host.parse::<std::net::IpAddr>().ok();
    nyx_core::ssrf::host_name_blocked(host)
        || nyx_core::offline::host_is_local(host)
        || ip.is_some_and(nyx_core::ssrf::ip_blocked)
        || (ip.is_none() && (!host.contains('.') || host.ends_with(".ts.net")))
}

/// The URL's host as a search dials it ([`nyx_core::http::dialed_host`]),
/// so the path a search takes is picked from the host it reaches.
fn searxng_host(url: &str) -> String {
    nyx_core::http::dialed_host(url).unwrap_or_default()
}

/// [`searxng_url_problem`], then for a public-looking name a best-effort
/// lookup: one that resolves to a private address is refused; a failed
/// lookup (offline, no DNS) passes, so saving never needs a connection.
fn check_searxng_url(url: &str, resolve: Resolve) -> Result<(), String> {
    if let Some(problem) = searxng_url_problem(url) {
        return Err(problem.into());
    }
    let host = searxng_host(url);
    if host.parse::<std::net::IpAddr>().is_err() && !on_your_network(&host) {
        if let Err(e) = resolve(&format!("{host}:443")) {
            if is_refused_private(&e.to_string()) {
                return Err(SEARXNG_NAME_PRIVATE.into());
            }
        }
    }
    Ok(())
}

/// The public-only resolver's refusal, as it reads inside a fetch error.
fn is_refused_private(err: &str) -> bool {
    err.contains("refused non-public address")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

struct CacheEntry {
    at: Instant,
    text: String,
}

struct SearchState {
    last: Option<Instant>,
    cache: HashMap<String, CacheEntry>,
    /// Sources that blocked a search lately, per app config folder.
    blocked: HashMap<(std::path::PathBuf, Source), Instant>,
    /// Identical queries that already exhausted the free chain, per config dir.
    dead_queries: HashMap<(std::path::PathBuf, String), u8>,
}

/// One place a search can go, in the order the chain tries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    DuckDuckGoLite,
    DuckDuckGoHtml,
    BraveHtml,
    Startpage,
    Mojeek,
    BingHtml,
    PublicSearxng,
    Searxng,
    Brave,
    Wikipedia,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::DuckDuckGoLite => "DuckDuckGo Lite",
            Self::DuckDuckGoHtml => "DuckDuckGo HTML",
            Self::BraveHtml => "Brave",
            Self::Startpage => "Startpage",
            Self::Mojeek => "Mojeek",
            Self::BingHtml => "Bing",
            Self::PublicSearxng => "public SearXNG",
            Self::Searxng => "SearXNG",
            Self::Brave => "Brave Search",
            Self::Wikipedia => "Wikipedia",
        }
    }

    /// DuckDuckGo alone treats a parse-empty page as a real "No results".
    /// Other whole-web sources continue the chain when their HTML yields nothing.
    fn accepts_empty(self) -> bool {
        matches!(self, Self::DuckDuckGoLite | Self::DuckDuckGoHtml)
    }
}

/// What one source did with a search.
enum Answer {
    Hits(Vec<Hit>),
    Blocked,
    Failed(String),
}

/// Hits, the source that gave them, and the sources that blocked first.
#[derive(Debug, PartialEq)]
struct Found {
    hits: Vec<Hit>,
    from: Source,
    blocked: Vec<Source>,
}

fn state() -> &'static Mutex<SearchState> {
    static S: OnceLock<Mutex<SearchState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(SearchState {
            last: None,
            cache: HashMap::new(),
            blocked: HashMap::new(),
            dead_queries: HashMap::new(),
        })
    })
}

pub(crate) fn schema() -> Value {
    json!({
        "type": "function",
        "name": "web_search",
        "description": "Search the public web for titles, URLs, snippets, and source (keyless default, or saved SearXNG/Brave key). Open links with web_fetch. Not read-only. If down, returns knowledge-fallback: answer from memory without repeating the query.",
        "parameters": {
            "type": "object",
            "properties": {
                "query": {"type": "string", "description": "Search query."}
            },
            "required": ["query"],
            "additionalProperties": false
        }
    })
}

pub(crate) fn run_with_ports(args: &Value, stop: &dyn Fn() -> bool) -> ToolOutput {
    match super::ports::current().fetch {
        Some(fetch) => run(args, fetch.as_ref(), stop),
        None => ToolOutput::err(super::NO_WEB_PORT),
    }
}

pub(crate) fn run(args: &Value, fetch: &dyn PageFetch, stop: &dyn Fn() -> bool) -> ToolOutput {
    let query = super::str_field(args, "query");
    let query = query.trim();
    if query.is_empty() {
        return ToolOutput::err("query is required");
    }
    if query.chars().count() > QUERY_CAP {
        return ToolOutput::err(format!("query is too long (max {QUERY_CAP} characters)"));
    }
    // Settings > Web search and its key are the app's, also in an agent's turn.
    let config_dir = crate::perm::app_config_dir();
    if nyx_core::offline::enabled() || crate::code_panel::app_wide_local_only(&config_dir) {
        return ToolOutput::ok(super::fence::fence("web_search", OFFLINE_MSG));
    }
    let settings = Settings::load(&config_dir);
    let cache_key = format!("{}|{query}", settings.backend.as_str());
    if let Some(hit) = cache_get(&cache_key) {
        return ToolOutput::ok(super::fence::fence("web_search", &hit));
    }
    rate_limit();
    if dead_query_count(&config_dir, query) >= 1 {
        return ToolOutput::ok(super::fence::fence("web_search", KNOWLEDGE_FALLBACK));
    }
    match search(query, &settings, &config_dir, fetch, stop) {
        Ok(found) => {
            clear_dead_query(&config_dir, query);
            let text = format!("{}{}", source_note(&found), format_hits(query, &found.hits));
            cache_put(&cache_key, &text);
            ToolOutput::ok(super::fence::fence("web_search", &text))
        }
        // A setting to fix ("…your own network…") must not read as offline.
        Err(err) if err.ends_with(&fix_in_settings("")) => ToolOutput::err(err),
        Err(err) if is_offline(&err) => {
            ToolOutput::ok(super::fence::fence("web_search", OFFLINE_MSG))
        }
        Err(err) if err.starts_with("Web search found no source") => {
            remember_dead_query(&config_dir, query);
            ToolOutput::ok(super::fence::fence(
                "web_search",
                &format!("{err}\n{KNOWLEDGE_FALLBACK}"),
            ))
        }
        Err(err) => match super::classify_transport_err(&err) {
            Some((kind, hint)) => ToolOutput::err_kind(err, kind, hint),
            None => ToolOutput::err(err),
        },
    }
}

fn is_offline(err: &str) -> bool {
    let e = err.to_ascii_lowercase();
    e.contains("dns")
        || e.contains("offline")
        || e.contains("network")
        || e.contains("timed out")
        || e.contains("timeout")
        || e.contains("connection")
        || e.contains("unreachable")
        || e.contains("name or service not known")
        || e.contains("failed to lookup")
        || e.contains("fetch failed")
}

fn rate_limit() {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(last) = g.last {
        let wait = MIN_GAP.saturating_sub(last.elapsed());
        if !wait.is_zero() {
            drop(g);
            std::thread::sleep(wait);
            g = state().lock().unwrap_or_else(|e| e.into_inner());
        }
    }
    g.last = Some(Instant::now());
}

fn cache_get(key: &str) -> Option<String> {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.cache.retain(|_, e| e.at.elapsed() < CACHE_TTL);
    g.cache.get(key).map(|e| e.text.clone())
}

fn cache_put(key: &str, text: &str) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.cache.insert(
        key.to_string(),
        CacheEntry {
            at: Instant::now(),
            text: text.to_string(),
        },
    );
}

fn search(
    query: &str,
    settings: &Settings,
    config_dir: &std::path::Path,
    fetch: &dyn PageFetch,
    stop: &dyn Fn() -> bool,
) -> Result<Found, String> {
    let one = |hits| Found {
        hits,
        from: Source::Searxng,
        blocked: Vec::new(),
    };
    match settings.backend {
        Backend::Searxng => search_searxng(query, &settings.searxng_url, fetch).map(one),
        Backend::Brave => search_brave(query, config_dir, fetch).map(|hits| Found {
            from: Source::Brave,
            ..one(hits)
        }),
        Backend::DuckDuckGo => search_chain(query, settings, config_dir, fetch, stop),
    }
}

/// The keyless chain: DuckDuckGo, then Brave / Startpage / Mojeek / Bing HTML,
/// public SearXNG, a saved SearXNG server or Brave API key, then Wikipedia.
/// A block moves on and is remembered for [`BLOCK_MEMORY`]. Only DuckDuckGo
/// treats an empty parse as a real "No results"; other sources continue.
fn search_chain(
    query: &str,
    settings: &Settings,
    config_dir: &std::path::Path,
    fetch: &dyn PageFetch,
    stop: &dyn Fn() -> bool,
) -> Result<Found, String> {
    let mut order = vec![
        Source::DuckDuckGoLite,
        Source::DuckDuckGoHtml,
        Source::BraveHtml,
        Source::Startpage,
        Source::Mojeek,
        Source::BingHtml,
        Source::PublicSearxng,
    ];
    if !settings.searxng_url.trim().is_empty() {
        order.push(Source::Searxng);
    }
    if brave_key(config_dir).ok().flatten().is_some() {
        order.push(Source::Brave);
    }
    order.push(Source::Wikipedia);
    let mut tried = Vec::new();
    let mut blocked = Vec::new();
    let mut failed = Vec::new();
    for source in order {
        if blocked_lately(config_dir, source) {
            tried.push(source);
            blocked.push(source);
            continue;
        }
        if stop() {
            return Err("search stopped".into());
        }
        tried.push(source);
        let answer = match source {
            Source::DuckDuckGoLite => keyless(
                &nyx_core::pulse_sources::duckduckgo_lite_url(query),
                nyx_core::pulse_sources::parse_duckduckgo_lite,
                fetch,
            ),
            Source::DuckDuckGoHtml => keyless(
                &nyx_core::pulse_sources::duckduckgo_html_url(query),
                nyx_core::pulse_sources::parse_duckduckgo_html,
                fetch,
            ),
            Source::BraveHtml => keyless(
                &nyx_core::pulse_sources::brave_html_url(query),
                nyx_core::pulse_sources::parse_brave_html,
                fetch,
            ),
            Source::Startpage => keyless(
                &nyx_core::pulse_sources::startpage_html_url(query),
                nyx_core::pulse_sources::parse_startpage_html,
                fetch,
            ),
            Source::Mojeek => keyless(
                &nyx_core::pulse_sources::mojeek_html_url(query),
                nyx_core::pulse_sources::parse_mojeek_html,
                fetch,
            ),
            Source::BingHtml => keyless(
                &nyx_core::pulse_sources::bing_html_url(query),
                nyx_core::pulse_sources::parse_bing_html,
                fetch,
            ),
            Source::PublicSearxng => public_searxng(query, config_dir, fetch, stop),
            Source::Wikipedia => keyless(
                &nyx_core::pulse_sources::wikipedia_opensearch_url(query),
                nyx_core::pulse_sources::parse_wikipedia_opensearch,
                fetch,
            ),
            Source::Searxng => keyed(search_searxng(query, &settings.searxng_url, fetch)),
            Source::Brave => keyed(search_brave(query, config_dir, fetch)),
        };
        match answer {
            Answer::Hits(hits) if !hits.is_empty() || source.accepts_empty() => {
                return Ok(Found {
                    hits,
                    from: source,
                    blocked,
                })
            }
            Answer::Hits(_) => {}
            Answer::Blocked => {
                remember_block(config_dir, source);
                blocked.push(source);
            }
            // No network reaches the next source either.
            Answer::Failed(err) if is_offline(&err) => return Err(err),
            Answer::Failed(_) => failed.push(source),
        }
    }
    Err(all_failed(&tried, &blocked, &failed))
}

/// Try the public SearXNG bases until one answers or all fail/block.
fn public_searxng(
    query: &str,
    config_dir: &std::path::Path,
    fetch: &dyn PageFetch,
    stop: &dyn Fn() -> bool,
) -> Answer {
    let mut last = Answer::Failed("no public SearXNG base".into());
    for base in nyx_core::pulse_sources::PUBLIC_SEARXNG_BASES {
        if stop() {
            return Answer::Failed("search stopped".into());
        }
        let url = nyx_core::pulse_sources::public_searxng_html_url(base, query);
        last = keyless(&url, nyx_core::pulse_sources::parse_searxng_html, fetch);
        match &last {
            Answer::Hits(hits) if !hits.is_empty() => return last,
            Answer::Blocked => {
                // One public host blocked: try the next; remember the whole
                // source only when every base is done.
                continue;
            }
            Answer::Failed(err) if is_offline(err) => return last,
            _ => continue,
        }
    }
    if matches!(last, Answer::Blocked) || matches!(last, Answer::Hits(_)) {
        remember_block(config_dir, Source::PublicSearxng);
        return Answer::Blocked;
    }
    last
}

/// One keyless GET, read for a block before it is parsed.
fn keyless(
    url: &str,
    parse: fn(&str, usize) -> Vec<nyx_core::pulse_sources::WebHit>,
    fetch: &dyn PageFetch,
) -> Answer {
    if let Err(err) = guard_hop(url) {
        return Answer::Failed(err);
    }
    let resp = match fetch.get(url) {
        Ok(resp) => resp,
        Err(err) => return Answer::Failed(err),
    };
    let body = String::from_utf8_lossy(&resp.body);
    if nyx_core::pulse_sources::search_blocked(resp.status, &body) {
        return Answer::Blocked;
    }
    if !(200..300).contains(&resp.status) {
        return Answer::Failed(format!("HTTP {}", resp.status));
    }
    Answer::Hits(
        parse(&body, MAX_RESULTS)
            .into_iter()
            .map(|h| Hit {
                title: h.title,
                url: h.url,
                snippet: h.snippet,
            })
            .collect(),
    )
}

/// A saved server or key: a 403 or 429 is a block like any other.
fn keyed(result: Result<Vec<Hit>, String>) -> Answer {
    match result {
        Ok(hits) => Answer::Hits(hits),
        Err(err) if err == "HTTP 403" || err == "HTTP 429" => Answer::Blocked,
        Err(err) => Answer::Failed(err),
    }
}

fn blocked_lately(config_dir: &std::path::Path, source: Source) -> bool {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.blocked.retain(|_, at| at.elapsed() < BLOCK_MEMORY);
    g.blocked.contains_key(&(config_dir.to_path_buf(), source))
}

fn remember_block(config_dir: &std::path::Path, source: Source) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.blocked
        .insert((config_dir.to_path_buf(), source), Instant::now());
}

/// Names for a list of sources; both DuckDuckGo endpoints read as one.
fn names(sources: &[Source]) -> String {
    let both =
        sources.contains(&Source::DuckDuckGoLite) && sources.contains(&Source::DuckDuckGoHtml);
    let mut out: Vec<&str> = Vec::new();
    for s in sources {
        let name = match s {
            Source::DuckDuckGoLite | Source::DuckDuckGoHtml if both => "DuckDuckGo",
            other => other.label(),
        };
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out.join(", ")
}

/// Always name the source that answered; mention earlier blocks when any.
fn source_note(found: &Found) -> String {
    if found.blocked.is_empty() {
        return format!("Results from {}.\n", found.from.label());
    }
    format!(
        "Results from {}; {} blocked this search.\n",
        found.from.label(),
        names(&found.blocked)
    )
}

fn all_failed(tried: &[Source], blocked: &[Source], failed: &[Source]) -> String {
    let list: Vec<&str> = tried.iter().map(|s| s.label()).collect();
    let mut out = format!(
        "Web search found no source that answered. Tried: {}.",
        list.join(", ")
    );
    if !blocked.is_empty() {
        out.push_str(&format!(" Blocked: {}.", names(blocked)));
    }
    if !failed.is_empty() {
        out.push_str(&format!(" Failed: {}.", names(failed)));
    }
    out
}

fn dead_query_count(config_dir: &std::path::Path, query: &str) -> u8 {
    let g = state().lock().unwrap_or_else(|e| e.into_inner());
    *g.dead_queries
        .get(&(config_dir.to_path_buf(), query.to_string()))
        .unwrap_or(&0)
}

fn remember_dead_query(config_dir: &std::path::Path, query: &str) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    let n = g
        .dead_queries
        .entry((config_dir.to_path_buf(), query.to_string()))
        .or_insert(0);
    *n = n.saturating_add(1);
}

fn clear_dead_query(config_dir: &std::path::Path, query: &str) {
    let mut g = state().lock().unwrap_or_else(|e| e.into_inner());
    g.dead_queries
        .remove(&(config_dir.to_path_buf(), query.to_string()));
}

fn guard_hop(url: &str) -> Result<(), String> {
    crate::harness::guard_model_text(&crate::perm::config_dir(), url, url)
}

fn get_text(url: &str, fetch: &dyn PageFetch) -> Result<String, String> {
    guard_hop(url)?;
    ok_text(fetch.get(url)?)
}

/// A 2xx answer's body as text; a redirect is never followed.
fn ok_text(resp: super::web_fetch::FetchResp) -> Result<String, String> {
    if !(200..300).contains(&resp.status) {
        return Err(format!("HTTP {}", resp.status));
    }
    String::from_utf8(resp.body).map_err(|_| "search reply was not utf-8".to_string())
}

/// `problem`, and where to change the setting behind it.
fn fix_in_settings(problem: &str) -> String {
    format!("{problem} Change it in {SETTINGS_PATH}.")
}

/// The saved server's resolver refused the address its name led to: say what
/// to change. Any other error stays as it is.
fn saved_server_refusal(err: String) -> String {
    if err.contains(nyx_core::http::SAVED_HOST_REFUSED) {
        fix_in_settings(SEARXNG_BAD_ADDRESS)
    } else {
        err
    }
}

/// One search on the saved SearXNG server on this computer or the user's
/// network: a fresh agent that may dial only `base`'s host and port
/// ([`nyx_core::http::Opts::saved_host`]) and follows no redirect.
fn saved_server_get(base: &str, url: &str) -> Result<super::web_fetch::FetchResp, String> {
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(10),
        overall: Some(Duration::from_secs(30)),
        redirects: 0,
        saved_host: true,
        ..Default::default()
    });
    let resp = nyx_core::http::with_saved_host(base, || {
        agent
            .get(url)
            .header("User-Agent", crate::USER_AGENT)
            .header("Accept", "application/json")
            .any_status()
            .call()
    });
    match resp {
        Ok(resp) => super::web_fetch::owned_response(resp.status(), resp),
        Err(err) => Err(format!("fetch failed: {err}")),
    }
}

fn search_searxng(query: &str, base: &str, fetch: &dyn PageFetch) -> Result<Vec<Hit>, String> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(format!("SearXNG needs a URL in {SETTINGS_PATH}."));
    }
    if let Some(problem) = searxng_url_problem(base) {
        return Err(fix_in_settings(problem));
    }
    let url = format!(
        "{base}/search?q={}&format=json",
        nyx_core::pulse_sources::query_value(query)
    );
    let body = if on_your_network(&searxng_host(base)) {
        guard_hop(&url)?;
        saved_server_get(base, &url)
            .and_then(ok_text)
            .map_err(saved_server_refusal)?
    } else {
        get_text(&url, fetch).map_err(|e| {
            if is_refused_private(&e) {
                fix_in_settings(SEARXNG_NAME_PRIVATE)
            } else {
                e
            }
        })?
    };
    parse_searxng_json(&body)
}

fn parse_searxng_json(body: &str) -> Result<Vec<Hit>, String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("SearXNG JSON: {e}"))?;
    let mut out = Vec::new();
    for r in v["results"].as_array().into_iter().flatten() {
        if out.len() >= MAX_RESULTS {
            break;
        }
        let title = r["title"].as_str().unwrap_or("").trim();
        let url = r["url"].as_str().unwrap_or("").trim();
        let snippet = r["content"]
            .as_str()
            .or_else(|| r["snippet"].as_str())
            .unwrap_or("")
            .trim();
        if title.is_empty() || url.is_empty() {
            continue;
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        out.push(Hit {
            title: title.chars().take(200).collect(),
            url: url.to_string(),
            snippet: snippet.chars().take(400).collect(),
        });
    }
    Ok(out)
}

fn search_brave(
    query: &str,
    config_dir: &std::path::Path,
    fetch: &dyn PageFetch,
) -> Result<Vec<Hit>, String> {
    let key = brave_key(config_dir)?
        .ok_or_else(|| format!("Brave Search needs an API key in {SETTINGS_PATH}."))?;
    let url = format!(
        "https://api.search.brave.com/res/v1/web/search?q={}&count={}",
        nyx_core::pulse_sources::query_value(query),
        MAX_RESULTS
    );
    guard_hop(&url)?;
    // Brave needs an API key header; PageFetch::get has no headers. Use the HTTP
    // facade directly with the same public-only resolver as web_fetch.
    let _ = fetch; // SSRF path still goes through guard_hop + public host below.
    let agent = nyx_core::http::agent(nyx_core::http::Opts {
        connect: Duration::from_secs(10),
        overall: Some(Duration::from_secs(30)),
        redirects: 0,
        public_only: true,
        ..Default::default()
    });
    let resp = agent
        .get(&url)
        .header("User-Agent", crate::USER_AGENT)
        .header("Accept", "application/json")
        .header("X-Subscription-Token", key.as_str())
        .call()
        .map_err(|e| format!("fetch failed: {e}"))?;
    if !(200..300).contains(&resp.status()) {
        return Err(format!("HTTP {}", resp.status()));
    }
    use std::io::Read as _;
    const BRAVE_BODY_CAP: usize = 2 * 1024 * 1024;
    let mut raw = Vec::new();
    resp.into_reader()
        .take((BRAVE_BODY_CAP + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("read failed: {e}"))?;
    if raw.len() > BRAVE_BODY_CAP {
        return Err("Brave Search response exceeded 2 MiB".into());
    }
    let body = String::from_utf8(raw).map_err(|e| format!("read failed: {e}"))?;
    parse_brave_json(&body)
}

fn parse_brave_json(body: &str) -> Result<Vec<Hit>, String> {
    let v: Value = serde_json::from_str(body).map_err(|e| format!("Brave JSON: {e}"))?;
    let mut out = Vec::new();
    for r in v["web"]["results"].as_array().into_iter().flatten() {
        if out.len() >= MAX_RESULTS {
            break;
        }
        let title = r["title"].as_str().unwrap_or("").trim();
        let url = r["url"].as_str().unwrap_or("").trim();
        let snippet = r["description"].as_str().unwrap_or("").trim();
        if title.is_empty() || url.is_empty() {
            continue;
        }
        out.push(Hit {
            title: title.chars().take(200).collect(),
            url: url.to_string(),
            snippet: snippet.chars().take(400).collect(),
        });
    }
    Ok(out)
}

fn brave_key(config_dir: &std::path::Path) -> Result<Option<Zeroizing<String>>, String> {
    crate::route::providers::named_key(config_dir, crate::route::providers::NamedKey::BraveSearch)
}

/// Save a Brave Search API key to the keyring (Settings). Empty clears it.
pub fn seal_brave_key(config_dir: &std::path::Path, key: &str) -> Result<(), String> {
    crate::route::providers::set_named_key(
        config_dir,
        crate::route::providers::NamedKey::BraveSearch,
        key,
    )
}

pub fn brave_key_present(config_dir: &std::path::Path) -> bool {
    brave_key(config_dir).ok().flatten().is_some()
}

fn format_hits(query: &str, hits: &[Hit]) -> String {
    let hits = filter_relevant(query, &dedupe_hits_by_host(hits));
    if hits.is_empty() {
        return format!("No results for {query:?}.");
    }
    let mut out = format!("Web search results for {query:?}:\n");
    for (i, h) in hits.iter().enumerate() {
        out.push_str(&format!("{}. {}\n   {}\n", i + 1, h.title, h.url));
        if !h.snippet.is_empty() {
            out.push_str(&format!("   {}\n", h.snippet));
        }
    }
    out.push_str("Open pages you rely on with web_fetch.\n");
    out
}

/// Keep the first hit per host so Sources does not list releases.rs twice.
fn dedupe_hits_by_host(hits: &[Hit]) -> Vec<Hit> {
    let mut out = Vec::with_capacity(hits.len());
    let mut seen = std::collections::HashSet::new();
    for h in hits {
        let host = hit_host(&h.url);
        if host.is_empty() || !seen.insert(host) {
            continue;
        }
        out.push(h.clone());
    }
    out
}

fn hit_host(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = rest.split('/').next().unwrap_or("").to_ascii_lowercase();
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

/// Drop obvious off-topic hits (e.g. the Rust video game for a programming
/// release-notes query) by token overlap and a small wrong-sense host list.
fn filter_relevant(query: &str, hits: &[Hit]) -> Vec<Hit> {
    if hits.is_empty() {
        return Vec::new();
    }
    let tokens = query_tokens(query);
    let prog = looks_programming(query);
    let rust_q = query_has_token(query, "rust");
    let mut scored: Vec<(usize, &Hit)> = Vec::with_capacity(hits.len());
    for h in hits {
        let host = hit_host(&h.url);
        if prog && rust_q && is_rust_game_host(&host) {
            continue;
        }
        let s = if tokens.is_empty() {
            1
        } else {
            token_score(&tokens, &hit_blob(h))
        };
        scored.push((s, h));
    }
    if scored.is_empty() {
        // Everything was a known collision — keep the original list rather than
        // returning silence for a live search.
        return hits.to_vec();
    }
    let best = scored.iter().map(|(s, _)| *s).max().unwrap_or(0);
    let min_keep = if best == 0 { 0 } else { best.div_ceil(2) };
    let out: Vec<Hit> = scored
        .into_iter()
        .filter(|(s, _)| *s >= min_keep)
        .map(|(_, h)| h.clone())
        .collect();
    if out.is_empty() {
        hits.to_vec()
    } else {
        out
    }
}

const QUERY_STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "for", "to", "of", "in", "on", "at", "is", "are", "was", "be",
    "with", "from", "by", "as", "it", "this", "that", "these", "those", "current", "latest", "new",
    "how", "what", "where", "when", "why", "which", "who", "web", "search", "find", "look",
    "about", "please", "show", "get", "cite", "real", "links", "link", "today", "now",
];

const PROGRAMMING_SIGNALS: &[&str] = &[
    "release",
    "notes",
    "changelog",
    "cargo",
    "crate",
    "crates",
    "compiler",
    "language",
    "lang",
    "docs",
    "documentation",
    "rfc",
    "stable",
    "nightly",
    "edition",
    "npm",
    "pip",
    "pypi",
    "maven",
    "sdk",
    "api",
    "programming",
    "stdlib",
    "toolchain",
];

fn query_tokens(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in query
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
    {
        if raw.len() < 3 || QUERY_STOPWORDS.contains(&raw) {
            continue;
        }
        if seen.insert(raw.to_string()) {
            out.push(raw.to_string());
        }
    }
    out
}

fn query_has_token(query: &str, want: &str) -> bool {
    query
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|t| t == want)
}

fn looks_programming(query: &str) -> bool {
    let lower = query.to_ascii_lowercase();
    PROGRAMMING_SIGNALS.iter().any(|s| lower.contains(s))
}

fn is_rust_game_host(host: &str) -> bool {
    host == "facepunch.com" || host.ends_with(".facepunch.com")
}

fn hit_blob(h: &Hit) -> String {
    format!("{} {} {}", h.title, h.url, h.snippet).to_ascii_lowercase()
}

fn token_score(tokens: &[String], blob: &str) -> usize {
    tokens.iter().filter(|t| blob.contains(t.as_str())).count()
}

/// True when the function tool named `web_search` should be stripped because
/// hosted xAI search is already on the wire.
pub fn is_function_web_search(tool: &Value) -> bool {
    tool.get("type").and_then(|t| t.as_str()) == Some("function")
        && tool.get("name").and_then(|n| n.as_str()) == Some("web_search")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    struct FakeFetch {
        body: String,
        calls: Arc<AtomicUsize>,
    }

    impl PageFetch for FakeFetch {
        fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        }
        fn get(&self, _url: &str) -> Result<super::super::web_fetch::FetchResp, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(super::super::web_fetch::FetchResp {
                status: 200,
                location: None,
                content_type: "text/html".into(),
                body: self.body.as_bytes().to_vec(),
            })
        }
    }

    struct FailFetch;

    /// A lookup that finds a public address.
    fn public(_: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
        Ok(vec![std::net::SocketAddr::from(([93, 184, 216, 34], 443))])
    }

    impl PageFetch for FailFetch {
        fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
            Err("dns failed for lite.duckduckgo.com: offline".into())
        }
        fn get(&self, _url: &str) -> Result<super::super::web_fetch::FetchResp, String> {
            Err("fetch failed: connection refused".into())
        }
    }

    #[test]
    fn schema_is_function_web_search() {
        let s = schema();
        assert_eq!(s["type"], "function");
        assert_eq!(s["name"], "web_search");
        assert!(s["parameters"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "query"));
    }

    #[test]
    fn formats_ddg_hits_and_fences() {
        let dir = crate::harness::test_dir("web-search-ddg");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let html = r#"
            <a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Frust&amp;rut=x" class='result-link'>Rust Lang</a>
            <td class='result-snippet'>A systems language.</td>
        "#;
        let fetch = FakeFetch {
            body: html.into(),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let out = run(&json!({"query": "rust"}), &fetch, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.contains("<<<UNTRUSTED source=web_search"),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("https://example.org/rust") || out.text.contains("example.org"),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("Rust Lang") || out.text.contains("results"),
            "{}",
            out.text
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn duckduckgo_anomaly_page_falls_to_knowledge_not_no_results() {
        let dir = crate::harness::test_dir("web-search-anomaly");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let html = r#"<html><body><div class="anomaly">Unfortunately, bots use DuckDuckGo, too.</div>
            <script src="/anomaly.js"></script></body></html>"#;
        let fetch = FakeFetch {
            body: html.into(),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let out = run(
            &json!({"query": "rust release notes anomaly"}),
            &fetch,
            &|| false,
        );
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.contains("Tried: DuckDuckGo Lite, DuckDuckGo HTML"),
            "{}",
            out.text
        );
        assert!(
            out.text.contains("couldn't search") || out.text.contains("Couldn't search"),
            "{}",
            out.text
        );
        assert!(!out.text.contains("No results"), "{}", out.text);
        let _ = std::fs::remove_dir_all(dir);
    }

    const ANOMALY: &str = r#"<html><body><div class="anomaly">Unfortunately, bots use DuckDuckGo, too.</div>
            <script src="/anomaly.js"></script></body></html>"#;
    const RUST_HIT: &str = r#"["rust release notes",["Rust 1.100 released"],["The Rust team is happy to announce 1.100."],["https://blog.rust-lang.org/2026/11/27/Rust-1.100.0.html"]]"#;

    /// Answers by host, and counts the calls to each host.
    struct HostFetch {
        replies: HashMap<&'static str, (u16, &'static str)>,
        calls: Arc<Mutex<HashMap<String, usize>>>,
    }

    impl HostFetch {
        fn new(replies: &[(&'static str, u16, &'static str)]) -> Self {
            Self {
                replies: replies.iter().map(|(h, s, b)| (*h, (*s, *b))).collect(),
                calls: Arc::new(Mutex::new(HashMap::new())),
            }
        }
        fn count(&self, host: &str) -> usize {
            *self.calls.lock().unwrap().get(host).unwrap_or(&0)
        }
    }

    impl PageFetch for HostFetch {
        fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        }
        fn get(&self, url: &str) -> Result<super::super::web_fetch::FetchResp, String> {
            let host = url
                .trim_start_matches("https://")
                .split('/')
                .next()
                .unwrap_or("")
                .to_string();
            *self.calls.lock().unwrap().entry(host.clone()).or_default() += 1;
            let (status, body) = self
                .replies
                .get(host.as_str())
                .copied()
                .unwrap_or((404, ""));
            Ok(super::super::web_fetch::FetchResp {
                status,
                location: None,
                content_type: "text/html".into(),
                body: body.as_bytes().to_vec(),
            })
        }
    }

    #[test]
    fn falls_back_after_duckduckgo_block_page_without_settings() {
        let dir = crate::harness::test_dir("web-search-fallback");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let fetch = HostFetch::new(&[
            ("lite.duckduckgo.com", 200, ANOMALY),
            ("html.duckduckgo.com", 200, ANOMALY),
            ("en.wikipedia.org", 200, RUST_HIT),
        ]);
        let out = run(&json!({"query": "rust release notes"}), &fetch, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("Rust 1.100 released"), "{}", out.text);
        assert!(out.text.contains("DuckDuckGo blocked"), "{}", out.text);
        assert!(
            out.text
                .contains("https://blog.rust-lang.org/2026/11/27/Rust-1.100.0.html"),
            "{}",
            out.text
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remembers_blocked_provider_for_ten_minutes() {
        let dir = crate::harness::test_dir("web-search-memory");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let fetch = HostFetch::new(&[
            ("lite.duckduckgo.com", 200, ANOMALY),
            ("html.duckduckgo.com", 200, ANOMALY),
            ("en.wikipedia.org", 200, RUST_HIT),
        ]);
        // Queries no other test sends, so the shared 90-second cache can't answer.
        let first = run(
            &json!({"query": "rust release notes memory"}),
            &fetch,
            &|| false,
        );
        assert!(!first.failed, "{}", first.text);
        assert_eq!(fetch.count("lite.duckduckgo.com"), 1);
        let second = run(
            &json!({"query": "rust release notes memory 1.100"}),
            &fetch,
            &|| false,
        );
        assert!(!second.failed, "{}", second.text);
        assert_eq!(fetch.count("lite.duckduckgo.com"), 1);
        assert_eq!(fetch.count("html.duckduckgo.com"), 1);
        assert_eq!(fetch.count("en.wikipedia.org"), 2);
        assert!(
            second.text.contains("DuckDuckGo blocked"),
            "{}",
            second.text
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn all_blocked_lists_tried_sources_and_knowledge_fallback() {
        let dir = crate::harness::test_dir("web-search-all-blocked");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let fetch = HostFetch::new(&[
            ("lite.duckduckgo.com", 429, "slow down"),
            ("html.duckduckgo.com", 200, ANOMALY),
            ("search.brave.com", 403, "forbidden"),
            ("www.startpage.com", 403, "forbidden"),
            ("www.mojeek.com", 403, "forbidden"),
            ("www.bing.com", 403, "forbidden"),
            ("searx.be", 403, "forbidden"),
            ("search.ononoki.org", 403, "forbidden"),
            ("en.wikipedia.org", 403, "forbidden"),
        ]);
        let out = run(
            &json!({"query": "rust release notes all blocked"}),
            &fetch,
            &|| false,
        );
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.contains("Tried: DuckDuckGo Lite, DuckDuckGo HTML"),
            "{}",
            out.text
        );
        assert!(out.text.contains("Brave"), "{}", out.text);
        assert!(out.text.contains("Blocked:"), "{}", out.text);
        assert!(
            out.text.contains("couldn't search") || out.text.contains("Couldn't search"),
            "{}",
            out.text
        );
        assert!(!out.text.contains("in Settings"), "{}", out.text);
        assert!(!out.text.contains("No results"), "{}", out.text);
        let _ = std::fs::remove_dir_all(dir);
    }

    const BRAVE_HIT: &str = r#"<div class="snippet"><a href="https://support.microsoft.com/audio-distorted">Headphones sound distorted</a>
        <div class="snippet-description">Common causes of distorted headphone audio on Windows.</div></div>"#;

    #[test]
    fn duckduckgo_blocked_falls_through_to_brave_and_names_source() {
        let dir = crate::harness::test_dir("web-search-brave-fallback");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let fetch = HostFetch::new(&[
            ("lite.duckduckgo.com", 200, ANOMALY),
            ("html.duckduckgo.com", 200, ANOMALY),
            ("search.brave.com", 200, BRAVE_HIT),
        ]);
        let out = run(
            &json!({"query": "headphones audio distorted windows"}),
            &fetch,
            &|| false,
        );
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.contains("Headphones sound distorted"),
            "{}",
            out.text
        );
        assert!(out.text.contains("Results from Brave"), "{}", out.text);
        assert!(out.text.contains("DuckDuckGo blocked"), "{}", out.text);
        assert!(
            out.text
                .contains("https://support.microsoft.com/audio-distorted"),
            "{}",
            out.text
        );
        assert!(!out.text.contains("Tell the user exactly"), "{}", out.text);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn identical_dead_search_does_not_repeat_the_same_hosts() {
        let dir = crate::harness::test_dir("web-search-no-identical-retry");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let fetch = HostFetch::new(&[
            ("lite.duckduckgo.com", 429, "slow"),
            ("html.duckduckgo.com", 200, ANOMALY),
            ("search.brave.com", 403, "no"),
            ("www.startpage.com", 403, "no"),
            ("www.mojeek.com", 403, "no"),
            ("www.bing.com", 403, "no"),
            ("searx.be", 403, "no"),
            ("search.ononoki.org", 403, "no"),
            ("en.wikipedia.org", 403, "no"),
        ]);
        let q = json!({"query": "headphones distorted identical retry"});
        let first = run(&q, &fetch, &|| false);
        assert!(!first.failed, "{}", first.text);
        assert!(first.text.contains("Couldn't search"), "{}", first.text);
        let lite_after_first = fetch.count("lite.duckduckgo.com");
        let brave_after_first = fetch.count("search.brave.com");
        assert!(lite_after_first >= 1, "first call must try DuckDuckGo");
        assert!(brave_after_first >= 1, "first call must try Brave");
        let second = run(&q, &fetch, &|| false);
        assert!(!second.failed, "{}", second.text);
        assert!(second.text.contains("Couldn't search"), "{}", second.text);
        assert_eq!(
            fetch.count("lite.duckduckgo.com"),
            lite_after_first,
            "second identical call must not re-hit DuckDuckGo"
        );
        assert_eq!(
            fetch.count("search.brave.com"),
            brave_after_first,
            "second identical call must not re-hit Brave"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn http_429_is_a_block_not_offline() {
        let dir = crate::harness::test_dir("web-search-429");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let fetch = HostFetch::new(&[
            ("lite.duckduckgo.com", 429, "Too Many Requests"),
            ("html.duckduckgo.com", 200, ANOMALY),
            ("en.wikipedia.org", 200, RUST_HIT),
        ]);
        let out = run(&json!({"query": "rust release notes"}), &fetch, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert!(!out.text.contains("unavailable"), "{}", out.text);
        assert!(out.text.contains("Rust 1.100 released"), "{}", out.text);
        assert!(out.text.contains("DuckDuckGo blocked"), "{}", out.text);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn duckduckgo_no_results_stops_the_chain() {
        let dir = crate::harness::test_dir("web-search-no-results");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let fetch = HostFetch::new(&[
            (
                "lite.duckduckgo.com",
                200,
                "<html><body>No results.</body></html>",
            ),
            ("en.wikipedia.org", 200, RUST_HIT),
        ]);
        let out = run(&json!({"query": "zzqx nothing here"}), &fetch, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("No results"), "{}", out.text);
        assert_eq!(fetch.count("html.duckduckgo.com"), 0);
        assert_eq!(fetch.count("en.wikipedia.org"), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn offline_returns_unavailable_not_error() {
        let dir = crate::harness::test_dir("web-search-offline");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let out = run(&json!({"query": "news today"}), &FailFetch, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert!(
            out.text.contains("unavailable") || out.text.contains("offline"),
            "{}",
            out.text
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn searxng_json_parses_title_url_snippet() {
        let body = r#"{"results":[{"title":"One","url":"https://a.example/","content":"snip"}]}"#;
        let hits = parse_searxng_json(body).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "One");
        assert_eq!(hits[0].url, "https://a.example/");
        assert_eq!(hits[0].snippet, "snip");
    }

    #[test]
    fn backend_parse_defaults_to_duckduckgo() {
        assert_eq!(Backend::parse(""), Backend::DuckDuckGo);
        assert_eq!(Backend::parse("searxng"), Backend::Searxng);
        assert_eq!(Backend::parse("brave"), Backend::Brave);
    }

    #[test]
    fn strips_function_web_search_detection() {
        assert!(is_function_web_search(
            &json!({"type":"function","name":"web_search"})
        ));
        assert!(!is_function_web_search(&json!({"type":"web_search"})));
        assert!(!is_function_web_search(
            &json!({"type":"function","name":"web_fetch"})
        ));
    }

    #[test]
    fn format_hits_numbers_up_and_collapses_duplicate_hosts() {
        let hits = [
            Hit {
                title: "Doc".into(),
                url: "https://doc.rust-lang.org/stable/releases.html".into(),
                snippet: "Official notes.".into(),
            },
            Hit {
                title: "1.99".into(),
                url: "https://releases.rs/docs/1.99.0/".into(),
                snippet: "Changelog.".into(),
            },
            Hit {
                title: "All".into(),
                url: "https://releases.rs/".into(),
                snippet: "Index.".into(),
            },
            Hit {
                title: "Blog".into(),
                url: "https://www.rust.dev/updates".into(),
                snippet: "Updates.".into(),
            },
        ];
        let text = format_hits("rust release", &hits);
        assert!(text.contains("1. Doc\n"), "{text}");
        assert!(text.contains("2. 1.99\n"), "{text}");
        assert!(text.contains("3. Blog\n"), "{text}");
        assert!(!text.contains("4."), "{text}");
        assert!(
            text.matches("releases.rs").count() == 1,
            "duplicate host must collapse: {text}"
        );
        assert!(text.contains("Official notes."), "{text}");
        assert!(!text.contains("Index."), "{text}");
    }

    #[test]
    fn drops_rust_game_hit_for_programming_release_notes() {
        let hits = [
            Hit {
                title: "Releases".into(),
                url: "https://doc.rust-lang.org/releases.html".into(),
                snippet: "Rust release notes for each stable.".into(),
            },
            Hit {
                title: "1.91.0".into(),
                url: "https://releases.rs/docs/1.91.0/".into(),
                snippet: "Changelog for the Rust language.".into(),
            },
            Hit {
                title: "Rust".into(),
                url: "https://rust.facepunch.com/".into(),
                snippet: "The only surviving multiplayer survival game.".into(),
            },
            Hit {
                title: "Blog".into(),
                url: "https://blog.rust-lang.org/releases/".into(),
                snippet: "Official Rust release announcements.".into(),
            },
        ];
        let kept = filter_relevant("current Rust release notes", &hits);
        assert!(
            !kept.iter().any(|h| h.url.contains("facepunch")),
            "game host must drop: {kept:?}"
        );
        assert!(
            kept.iter().any(|h| h.url.contains("rust-lang.org")),
            "programming hits must stay: {kept:?}"
        );
        let text = format_hits("current Rust release notes", &hits);
        assert!(!text.contains("facepunch"), "{text}");
        assert!(text.contains("doc.rust-lang.org"), "{text}");
    }

    #[test]
    fn keeps_rust_game_hit_when_query_asks_for_the_game() {
        let hits = [
            Hit {
                title: "Rust".into(),
                url: "https://rust.facepunch.com/".into(),
                snippet: "The Facepunch multiplayer survival game.".into(),
            },
            Hit {
                title: "Steam".into(),
                url: "https://store.steampowered.com/app/252490/Rust/".into(),
                snippet: "Buy Rust on Steam.".into(),
            },
        ];
        let kept = filter_relevant("Rust game Facepunch", &hits);
        assert!(
            kept.iter().any(|h| h.url.contains("facepunch")),
            "game query must keep Facepunch: {kept:?}"
        );
    }

    #[test]
    fn settings_save_round_trips_and_keeps_other_keys() {
        let dir = crate::harness::test_dir("web-search-save");
        std::fs::write(dir.join("app.json"), r#"{"weeklySpendCapUsd":5}"#).unwrap();
        let s = Settings {
            backend: Backend::Searxng,
            searxng_url: " https://searx.example ".into(),
            ..Settings::default()
        };
        s.save_with(&dir, &public).unwrap();
        assert_eq!(
            Settings::load(&dir),
            Settings {
                backend: Backend::Searxng,
                searxng_url: "https://searx.example".into(),
                openrouter_web_search: false,
            }
        );
        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).unwrap()).unwrap();
        assert_eq!(
            raw,
            json!({
                "weeklySpendCapUsd": 5,
                "webSearch": {"backend": "searxng", "searxngUrl": "https://searx.example"}
            })
        );
        Settings::default().save(&dir).unwrap();
        let raw: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("app.json")).unwrap()).unwrap();
        assert_eq!(raw["webSearch"], json!({"backend": "duckduckgo"}));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn save_refuses_a_bad_searxng_url_and_writes_nothing() {
        let dir = crate::harness::test_dir("web-search-bad-url");
        let long = format!("https://{}", "a".repeat(510));
        for url in ["ftp://x", "searx.example", "https://a b", long.as_str()] {
            let s = Settings {
                backend: Backend::Searxng,
                searxng_url: url.into(),
                ..Settings::default()
            };
            assert_eq!(
                s.save_with(&dir, &public),
                Err(BAD_SEARXNG_URL.to_string()),
                "{url}"
            );
        }
        for url in [
            "http://127.1",
            "http://2130706433",
            "http://0x7f.1",
            "http://169.254.169.254",
            "http://[fe80::1]:8888",
            "http://0.0.0.0:8888",
            "http://224.0.0.1",
            "http://240.0.0.1",
            "http://[::ffff:169.254.169.254]",
            "http://[::7f00:1]",
        ] {
            let s = Settings {
                backend: Backend::Searxng,
                searxng_url: url.into(),
                ..Settings::default()
            };
            assert_eq!(
                s.save_with(&dir, &public),
                Err(SEARXNG_BAD_HOST.to_string()),
                "{url}"
            );
        }
        for url in [
            "http://192.168.1.5:88888",
            "https://searx.example:99999",
            "http://nas:88a",
            "http://nas:-1",
        ] {
            let s = Settings {
                backend: Backend::Searxng,
                searxng_url: url.into(),
                ..Settings::default()
            };
            assert_eq!(
                s.save_with(&dir, &public),
                Err(SEARXNG_UNREADABLE.to_string()),
                "{url}"
            );
        }
        assert_eq!(searxng_url_problem("http://"), Some(SEARXNG_BAD_HOST));
        assert!(!dir.join("app.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn searxng_urls_on_this_computer_or_your_network_save_without_a_lookup() {
        let dir = crate::harness::test_dir("web-search-lan-url");
        let asked = std::cell::RefCell::new(Vec::new());
        let refuse = |netloc: &str| -> std::io::Result<Vec<std::net::SocketAddr>> {
            asked.borrow_mut().push(netloc.to_string());
            nyx_core::ssrf::public_only_resolve("localhost:443")
        };
        for url in [
            "http://localhost:8888",
            "http://127.0.0.1:8888",
            "http://192.168.1.5:8888",
            "http://100.101.102.103",
            "http://[::1]:8888",
            "http://[fd00::5]:8888",
            "http://searx.local",
            "http://searx.lan:8888",
            "http://searxng:8080",
            "http://NAS:8888/",
            "http://100.64.0.1.",
            "http://localhost.:8888",
            "https://Box.tailnet.ts.net./",
        ] {
            let s = Settings {
                backend: Backend::Searxng,
                searxng_url: url.into(),
                ..Settings::default()
            };
            assert_eq!(s.save_with(&dir, &refuse), Ok(()), "{url}");
            assert_eq!(Settings::load(&dir).searxng_url, url);
            assert_eq!(searxng_url_problem(url), None, "{url}");
        }
        assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_name_that_resolves_privately_is_refused_and_a_failed_lookup_passes() {
        let dir = crate::harness::test_dir("web-search-resolve");
        let searx = |url: &str| Settings {
            backend: Backend::Searxng,
            searxng_url: url.into(),
            ..Settings::default()
        };
        let asked = std::cell::RefCell::new(Vec::new());
        let private = |netloc: &str| -> std::io::Result<Vec<std::net::SocketAddr>> {
            asked.borrow_mut().push(netloc.to_string());
            nyx_core::ssrf::public_only_resolve("localhost:443")
        };
        assert_eq!(
            searx("https://Searx.Home.Example./").save_with(&dir, &private),
            Err(SEARXNG_NAME_PRIVATE.to_string())
        );
        assert_eq!(*asked.borrow(), ["searx.home.example:443"]);
        // Other dots and escapes are read the way a search dials the name.
        for url in [
            "http://searx\u{3002}home\u{ff0e}example",
            "http://searx%2Ehome%2Eexample",
        ] {
            asked.borrow_mut().clear();
            assert_eq!(searxng_url_problem(url), None, "{url}");
            assert_eq!(
                searx(url).save_with(&dir, &private),
                Err(SEARXNG_NAME_PRIVATE.to_string()),
                "{url}"
            );
            assert_eq!(*asked.borrow(), ["searx.home.example:443"], "{url}");
        }
        assert!(!dir.join("app.json").exists());
        let no_dns = |_: &str| -> std::io::Result<Vec<std::net::SocketAddr>> {
            Err(std::io::Error::other(
                "dns failed for searx.example: offline",
            ))
        };
        searx("https://searx.example")
            .save_with(&dir, &no_dns)
            .unwrap();
        assert_eq!(Settings::load(&dir).searxng_url, "https://searx.example");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_old_url_never_blocks_a_backend_pick_and_searches_say_what_to_fix() {
        let dir = crate::harness::test_dir("web-search-old-url");
        std::fs::write(
            dir.join("app.json"),
            r#"{"webSearch":{"backend":"duckduckgo","searxngUrl":"http://169.254.169.254"}}"#,
        )
        .unwrap();
        let old = Settings::load(&dir);
        let pick = |backend| Settings {
            backend,
            ..old.clone()
        };
        pick(Backend::Brave).save_with(&dir, &public).unwrap();
        pick(Backend::Searxng).save_with(&dir, &public).unwrap();
        let picked = Settings::load(&dir);
        assert_eq!(picked, pick(Backend::Searxng));
        assert_eq!(
            searxng_url_problem(&picked.searxng_url),
            Some(SEARXNG_BAD_HOST)
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let fetch = FakeFetch {
            body: "{}".into(),
            calls: calls.clone(),
        };
        assert_eq!(
            search("rust", &picked, &dir, &fetch, &|| false),
            Err(format!(
                "{SEARXNG_BAD_HOST} Change it in Settings → AI models → Web search."
            ))
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "nothing was dialed");
        // A new URL is still checked.
        assert_eq!(
            Settings {
                backend: Backend::Searxng,
                searxng_url: "http://0.0.0.0:8888".into(),
                ..Settings::default()
            }
            .save_with(&dir, &public),
            Err(SEARXNG_BAD_HOST.to_string())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    struct RefusedFetch;

    impl PageFetch for RefusedFetch {
        fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
            Ok(vec![IpAddr::from([93, 184, 216, 34])])
        }
        fn get(&self, url: &str) -> Result<super::super::web_fetch::FetchResp, String> {
            // The real fetch, for a host the public-only resolver refuses.
            assert!(url.starts_with("https://searx.example/search?q="), "{url}");
            super::super::web_fetch::UreqFetch::new().get("http://localhost:9/")
        }
    }

    #[test]
    fn a_searxng_name_that_dials_privately_is_an_error_not_offline() {
        let dir = crate::harness::test_dir("web-search-refused");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        std::fs::write(
            dir.join("app.json"),
            r#"{"webSearch":{"backend":"searxng","searxngUrl":"https://searx.example"}}"#,
        )
        .unwrap();
        let out = run(&json!({"query": "refused dial"}), &RefusedFetch, &|| false);
        assert!(out.failed, "{}", out.text);
        assert_eq!(
            out.text,
            format!("{SEARXNG_NAME_PRIVATE} Change it in Settings → AI models → Web search.")
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A one-request HTTP server on 127.0.0.1: answers `reply` and hands back
    /// the request's first line.
    fn serve_once(reply: String) -> (u16, std::thread::JoinHandle<String>) {
        serve_once_at("127.0.0.1", reply)
    }

    fn serve_once_at(ip: &str, reply: String) -> (u16, std::thread::JoinHandle<String>) {
        use std::io::{BufRead, Write};
        let listener = std::net::TcpListener::bind((ip, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            reader.get_mut().write_all(reply.as_bytes()).unwrap();
            first.trim_end().to_string()
        });
        (port, seen)
    }

    fn save_searxng(dir: &std::path::Path, url: &str) {
        std::fs::write(
            dir.join("app.json"),
            json!({"webSearch": {"backend": "searxng", "searxngUrl": url}}).to_string(),
        )
        .unwrap();
    }

    #[test]
    fn a_searxng_server_on_this_computer_answers_searches() {
        let dir = crate::harness::test_dir("web-search-lan");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        crate::tools::fence::reset_run_nonce_for_tests();
        let body = r#"{"results":[{"title":"One","url":"https://a.example/","content":"snip"}]}"#;
        let (port, seen) = serve_once(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        save_searxng(&dir, &format!("http://127.0.0.1:{port}"));
        // The shared public-only fetch would fail: the saved server is dialed on its own.
        let out = run(&json!({"query": "lan box"}), &FailFetch, &|| false);
        assert!(!out.failed, "{}", out.text);
        assert!(out.text.contains("One"), "{}", out.text);
        assert!(out.text.contains("https://a.example/"), "{}", out.text);
        assert!(out.text.contains("snip"), "{}", out.text);
        assert_eq!(
            seen.join().unwrap(),
            "GET /search?q=lan%20box&format=json HTTP/1.1"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_search_sent_to_the_saved_server_is_logged_in_privacy() {
        let dir = crate::harness::test_dir("web-search-lan-egress");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let body = r#"{"results":[]}"#;
        // 127.0.0.2 takes the saved-server path but isn't a local test
        // destination, so the egress guard logs it as it would a LAN box.
        let (port, seen) = serve_once_at(
            "127.0.0.2",
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        let settings = Settings {
            backend: Backend::Searxng,
            searxng_url: format!("http://127.0.0.2:{port}"),
            ..Settings::default()
        };
        assert_eq!(searxng_url_problem(&settings.searxng_url), None);
        let fetch = FailFetch;
        assert_eq!(
            search("rust", &settings, &dir, &fetch, &|| false).map(|f| f.hits),
            Ok(Vec::new())
        );
        assert_eq!(
            seen.join().unwrap(),
            "GET /search?q=rust&format=json HTTP/1.1"
        );
        let logged: Vec<(String, String)> = crate::harness::read_egress(&dir)
            .into_iter()
            .map(|l| (l.dest, l.basis))
            .collect();
        assert_eq!(logged, [("127.0.0.2".to_string(), "chat".to_string())]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_search_for_a_recalled_line_goes_and_is_logged_as_personal() {
        use crate::harness::DataClass;
        let dir = crate::harness::test_dir("web-search-recall");
        let _cfg = crate::perm::ConfigGuard::set(&dir);
        let line = "the harbor ferry leaves at nine";
        let _recall = crate::harness::RecallScope::enter(vec![line.to_string()]);
        let fetch = FakeFetch {
            body: r#"{"results":[{"title":"Ferry","url":"https://a.example/","content":"times"}]}"#
                .into(),
            calls: Arc::new(AtomicUsize::new(0)),
        };
        let hits = search_searxng(line, "https://searx.example", &fetch).unwrap();
        assert_eq!(hits[0].title, "Ferry");
        assert_eq!(fetch.calls.load(Ordering::SeqCst), 1);
        let log = crate::harness::read_egress(&dir);
        let rows: Vec<(&str, &str, &[DataClass])> = log
            .iter()
            .map(|l| (l.dest.as_str(), l.basis.as_str(), l.data_classes.as_slice()))
            .collect();
        assert_eq!(
            rows,
            vec![(
                "searx.example",
                "recall",
                &[DataClass::Chat, DataClass::Personal][..]
            )]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_redirect_from_the_saved_searxng_server_is_not_followed() {
        let dir = crate::harness::test_dir("web-search-lan-redirect");
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let elsewhere = other.local_addr().unwrap().port();
        let (port, seen) = serve_once(format!(
            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{elsewhere}/search\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ));
        let settings = Settings {
            backend: Backend::Searxng,
            searxng_url: format!("http://127.0.0.1:{port}"),
            ..Settings::default()
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let fetch = FakeFetch {
            body: "{}".into(),
            calls: calls.clone(),
        };
        assert_eq!(
            search("rust", &settings, &dir, &fetch, &|| false),
            Err("HTTP 302".to_string())
        );
        assert_eq!(
            seen.join().unwrap(),
            "GET /search?q=rust&format=json HTTP/1.1"
        );
        assert!(other.accept().is_err(), "the redirect was not followed");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_local_name_that_leads_somewhere_refused_says_what_to_fix_not_offline() {
        let refused = format!(
            "fetch failed: resolve dns name 'nas:8888': nas → 127.0.0.1: {}",
            nyx_core::http::SAVED_HOST_REFUSED
        );
        let said = saved_server_refusal(refused);
        assert_eq!(
            said,
            format!("{SEARXNG_BAD_ADDRESS} Change it in Settings → AI models → Web search.")
        );
        assert!(said.ends_with(&fix_in_settings("")));
        assert_eq!(
            saved_server_refusal("fetch failed: connection refused".into()),
            "fetch failed: connection refused"
        );
    }

    #[test]
    fn backend_ids_are_strict_and_labels_are_the_list() {
        assert_eq!(Backend::from_id("searxng"), Some(Backend::Searxng));
        assert_eq!(Backend::from_id("brave"), Some(Backend::Brave));
        assert_eq!(Backend::from_id("duckduckgo"), Some(Backend::DuckDuckGo));
        assert_eq!(Backend::from_id("searx"), None);
        assert_eq!(Backend::from_id("google"), None);
        let labels: Vec<&str> = BACKENDS.iter().map(|(_, l)| *l).collect();
        assert_eq!(
            labels,
            [
                "DuckDuckGo Lite (free, no key)",
                "SearXNG (self-hosted URL)",
                "Brave Search (your API key)"
            ]
        );
    }

    #[test]
    fn the_brave_key_goes_to_the_vault_only() {
        let dir = crate::harness::test_dir("web-search-brave");
        crate::route::providers::use_vault_for(
            &dir,
            Arc::new(crate::route::providers::MemoryVault::default()),
        );
        assert!(!brave_key_present(&dir));
        seal_brave_key(&dir, "  sk-abcdefghijklmnopqrstuv ").unwrap();
        assert!(brave_key_present(&dir));
        assert_eq!(
            brave_key(&dir).unwrap().as_deref().map(String::as_str),
            Some("sk-abcdefghijklmnopqrstuv")
        );
        assert!(!dir.join("app.json").exists(), "never in app.json");
        seal_brave_key(&dir, "").unwrap();
        assert!(!brave_key_present(&dir));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_brave_key_without_a_keyring_says_so() {
        let dir = crate::harness::test_dir("web-search-brave-off");
        assert_eq!(
            seal_brave_key(&dir, "sk-abcdefghijklmnopqrstuv"),
            Err(crate::route::providers::KEYRING_OFF.to_string())
        );
        assert!(!brave_key_present(&dir));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_missing_searxng_url_or_brave_key_names_the_settings_page() {
        let dir = crate::harness::test_dir("web-search-missing");
        crate::route::providers::use_vault_for(
            &dir,
            Arc::new(crate::route::providers::MemoryVault::default()),
        );
        let searx = Settings {
            backend: Backend::Searxng,
            searxng_url: String::new(),
            ..Settings::default()
        };
        assert_eq!(
            search("rust", &searx, &dir, &FailFetch, &|| false),
            Err("SearXNG needs a URL in Settings → AI models → Web search.".to_string())
        );
        let brave = Settings {
            backend: Backend::Brave,
            searxng_url: String::new(),
            ..Settings::default()
        };
        assert_eq!(
            search("rust", &brave, &dir, &FailFetch, &|| false),
            Err("Brave Search needs an API key in Settings → AI models → Web search.".to_string())
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
