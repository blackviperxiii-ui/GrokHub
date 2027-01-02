//! Modrinth (`api.modrinth.com/v2`): keyless search, project and versions.
//! Every request carries a unique User-Agent, as Modrinth asks.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::allowlist::Source;
use super::ids::GameKey;
use super::source::*;

const API: &str = "https://api.modrinth.com/v2";

/// The User-Agent Modrinth asks every client to send.
pub fn user_agent() -> String {
    format!(
        "Loadout/{} (github.com/blackviperxiii-ui/GrokHub)",
        env!("CARGO_PKG_VERSION")
    )
}

fn project_type(game: GameKey) -> Result<&'static str, SourceError> {
    match game {
        GameKey::Modrinth(t) => Ok(t),
        _ => Err(SourceError::Unsupported("Not a Modrinth game.".into())),
    }
}

fn req(url: String) -> Request {
    Request::get(Source::Modrinth, url).header("user-agent", &user_agent())
}

pub fn search_request(game: GameKey, q: &Query) -> Result<Request, SourceError> {
    let kind = project_type(game)?;
    let index = match (q.text(), q.browse) {
        (Some(_), _) => "relevance",
        (None, Browse::Popular) => "downloads",
        (None, Browse::Trending) => "follows",
        (None, Browse::Updated) => "updated",
    };
    let facets = enc(&format!("[[\"project_type:{kind}\"]]"));
    let text = q
        .text()
        .map(|t| format!("query={}&", enc(t)))
        .unwrap_or_default();
    Ok(req(format!(
        "{API}/search?{text}facets={facets}&index={index}&offset={}&limit={PAGE_SIZE}",
        q.offset()
    ))
    .with_text(q.text().is_some()))
}

#[derive(Deserialize)]
struct SearchBody {
    hits: Vec<Hit>,
    #[serde(default)]
    total_hits: Option<u64>,
}

#[derive(Deserialize)]
struct Hit {
    project_id: String,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    follows: u64,
    #[serde(default)]
    date_modified: String,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    icon_url: Option<String>,
}

fn page_url(slug: &str) -> String {
    format!("https://modrinth.com/mod/{slug}")
}

pub fn parse_search(body: &[u8]) -> Result<Page, SourceError> {
    let b: SearchBody = parse_json(body)?;
    Ok(Page {
        total: b.total_hits,
        mods: b
            .hits
            .into_iter()
            .map(|h| ModSummary {
                source: Some(Source::Modrinth.into()),
                page_url: page_url(&h.slug),
                id: h.project_id,
                name: h.title,
                author: h.author,
                summary: h.description,
                downloads: h.downloads,
                likes: h.follows,
                updated: unix_from_iso(&h.date_modified),
                adult: false,
                icon_url: h.icon_url.filter(|u| !u.is_empty()),
                categories: h.categories,
            })
            .collect(),
    })
}

fn safe_id(id: &str) -> Result<&str, SourceError> {
    if !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Ok(id)
    } else {
        Err(SourceError::Unsupported(
            "That isn't a Modrinth project id.".into(),
        ))
    }
}

pub fn detail_request(id: &str) -> Result<Request, SourceError> {
    Ok(req(format!("{API}/project/{}", safe_id(id)?)))
}

#[derive(Deserialize)]
struct Project {
    id: String,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    followers: u64,
    #[serde(default)]
    updated: String,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    icon_url: Option<String>,
}

pub fn parse_detail(body: &[u8]) -> Result<ModDetail, SourceError> {
    let p: Project = parse_json(body)?;
    Ok(ModDetail {
        description: plain_text(&p.body, DESCRIPTION_CAP),
        game_versions: p.game_versions,
        summary: ModSummary {
            source: Some(Source::Modrinth.into()),
            page_url: page_url(&p.slug),
            id: p.id,
            name: p.title,
            author: String::new(),
            summary: p.description,
            downloads: p.downloads,
            likes: p.followers,
            updated: unix_from_iso(&p.updated),
            adult: false,
            icon_url: p.icon_url.filter(|u| !u.is_empty()),
            categories: p.categories,
        },
    })
}

pub fn files_request(id: &str) -> Result<Request, SourceError> {
    Ok(req(format!("{API}/project/{}/version", safe_id(id)?)))
}

#[derive(Deserialize)]
struct Version {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version_number: String,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    date_published: String,
    #[serde(default)]
    files: Vec<VFile>,
    #[serde(default)]
    dependencies: Vec<Dep>,
}

#[derive(Deserialize)]
struct VFile {
    url: String,
    filename: String,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    hashes: Hashes,
}

#[derive(Deserialize, Default)]
struct Hashes {
    sha512: Option<String>,
    sha1: Option<String>,
}

#[derive(Deserialize)]
struct Dep {
    project_id: Option<String>,
    #[serde(default)]
    dependency_type: String,
}

impl Version {
    /// The version's primary file.
    fn into_file(self) -> Option<ModFile> {
        let v = self;
        let file = v
            .files
            .iter()
            .position(|f| f.primary)
            .or(if v.files.is_empty() { None } else { Some(0) })?;
        let f = &v.files[file];
        let hash = f
            .hashes
            .sha512
            .clone()
            .map(FileHash::Sha512)
            .or_else(|| f.hashes.sha1.clone().map(FileHash::Sha1));
        Some(ModFile {
            id: v.id,
            name: v.name,
            file_name: f.filename.clone(),
            version: v.version_number,
            size: f.size,
            hash,
            download: Download::Direct(f.url.clone()),
            game_versions: v.game_versions,
            deps: v
                .dependencies
                .into_iter()
                .filter(|d| d.dependency_type == "required")
                .filter_map(|d| d.project_id)
                .collect(),
            primary: false,
            uploaded: unix_from_iso(&v.date_published),
        })
    }
}

/// Newest versions first, one file each (the primary one), at most ten.
pub fn parse_files(body: &[u8]) -> Result<Vec<ModFile>, SourceError> {
    Ok(parse_builds(body, None)?
        .into_iter()
        .map(|b| b.file)
        .collect())
}

/// The Minecraft mod loaders Nyx Agent recognizes, as Modrinth names them.
const LOADERS: [(&str, &str); 4] = [
    ("fabric", "Fabric"),
    ("quilt", "Quilt"),
    ("forge", "Forge"),
    ("neoforge", "NeoForge"),
];

fn loader_label(id: &str) -> String {
    LOADERS
        .iter()
        .find(|(l, _)| *l == id)
        .map_or_else(|| id.to_string(), |(_, label)| (*label).to_string())
}

fn known_loader(word: &str) -> Option<&'static str> {
    LOADERS
        .iter()
        .map(|(l, _)| *l)
        .find(|l| l.eq_ignore_ascii_case(word))
}

/// The mod loader and game version a Minecraft folder runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub loader: String,
    pub version: String,
}

/// One file and the mod loaders it is built for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Build {
    pub file: ModFile,
    pub loaders: Vec<String>,
}

impl Build {
    /// A CurseForge file, which lists its loaders among its game versions.
    pub fn from_tagged(mut file: ModFile) -> Self {
        let mut loaders = Vec::new();
        file.game_versions.retain(|v| match known_loader(v) {
            Some(l) => {
                loaders.push(l.to_string());
                false
            }
            None => v.starts_with(|c: char| c.is_ascii_digit()),
        });
        file.game_versions.sort_by_cached_key(|v| {
            v.split('.')
                .map(|p| p.parse::<u32>().unwrap_or(0))
                .collect::<Vec<_>>()
        });
        Self { file, loaders }
    }

    /// "Fabric, Quilt · Minecraft 1.20–1.20.4".
    pub fn fits(&self) -> String {
        let mut parts = Vec::new();
        if !self.loaders.is_empty() {
            let names: Vec<String> = self.loaders.iter().map(|l| loader_label(l)).collect();
            parts.push(names.join(", "));
        }
        match self.file.game_versions.as_slice() {
            [] => {}
            [one] => parts.push(format!("Minecraft {one}")),
            [first, .., last] => parts.push(format!("Minecraft {first}–{last}")),
        }
        parts.join(" · ")
    }
}

fn is_release(v: &str) -> bool {
    v.contains('.')
        && v.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// NeoForge numbers its builds after the game: `21.1.77` is for 1.21.1,
/// `21.0.5` for 1.21 and `26.1.0.3` for 26.1.
fn neoforge_game(build: &str) -> Option<String> {
    let n: Vec<u32> = build
        .split(['.', '-'])
        .map_while(|p| p.parse().ok())
        .collect();
    let (major, minor) = (*n.first()?, *n.get(1)?);
    Some(match (major, minor) {
        (20..=25, 0) => format!("1.{major}"),
        (20..=25, _) => format!("1.{major}.{minor}"),
        (26.., _) => match n.get(2) {
            Some(patch) if *patch > 0 => format!("{major}.{minor}.{patch}"),
            _ => format!("{major}.{minor}"),
        },
        _ => return None,
    })
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

impl Instance {
    /// "Fabric 1.20.1".
    pub fn label(&self) -> String {
        format!("{} {}", loader_label(&self.loader), self.version)
    }

    /// Quilt also runs Fabric mods.
    fn loaders(&self) -> Vec<&str> {
        match self.loader.as_str() {
            "quilt" => vec!["quilt", "fabric"],
            other => vec![other],
        }
    }

    /// Whether `b` runs here. A file that names no loader isn't ruled out.
    pub fn runs(&self, b: &Build) -> bool {
        let ok = self.loaders();
        (b.loaders.is_empty() || b.loaders.iter().any(|l| ok.contains(&l.as_str())))
            && b.file.game_versions.contains(&self.version)
    }

    /// The instance a launcher version id names, from its version file and
    /// then from the id itself. `None` for an unmodded version.
    fn of_version(dir: &Path, id: &str) -> Option<Self> {
        if id.is_empty() || id.contains(['/', '\\']) || id == ".." {
            return None;
        }
        let meta = read_json(&dir.join("versions").join(id).join(format!("{id}.json")))
            .unwrap_or_default();
        let libs: Vec<&str> = meta["libraries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l["name"].as_str())
            .collect();
        let lib = |prefix: &str| libs.iter().find_map(|l| l.strip_prefix(prefix));
        let low = id.to_ascii_lowercase();
        let loader = if lib("net.neoforged").is_some() || low.contains("neoforge") {
            "neoforge"
        } else if lib("org.quiltmc:quilt-loader").is_some() || low.contains("quilt") {
            "quilt"
        } else if lib("net.fabricmc:fabric-loader").is_some() || low.contains("fabric") {
            "fabric"
        } else if lib("net.minecraftforge").is_some() || low.contains("forge") {
            "forge"
        } else {
            return None;
        };
        let args: Vec<&str> = meta["arguments"]["game"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let arg = args
            .windows(2)
            .find(|w| w[0] == "--fml.mcVersion")
            .map(|w| w[1]);
        let named = meta["inheritsFrom"]
            .as_str()
            .or(arg)
            .or_else(|| lib("net.fabricmc:intermediary:"))
            .or_else(|| lib("org.quiltmc:hashed:"))
            .map(str::to_string);
        let version = named.or_else(|| {
            if let Some(build) = low.strip_prefix("neoforge-") {
                return neoforge_game(build);
            }
            if let Some((_, rest)) = low.split_once("-loader-") {
                return rest.split_once('-').map(|(_, v)| v.to_string());
            }
            let head = low.split(['-', ' ', '_']).next()?;
            is_release(head).then(|| head.to_string())
        })?;
        Some(Self {
            loader: loader.into(),
            version,
        })
    }

    /// The modded instance that plays in `dir`: the launcher profile used
    /// last, or else the newest modded version installed there.
    pub fn detect(dir: &Path) -> Option<Self> {
        let mut profiles: Vec<(String, String)> = Vec::new();
        for file in [
            "launcher_profiles.json",
            "launcher_profiles_microsoft_store.json",
        ] {
            let all = read_json(&dir.join(file)).unwrap_or_default();
            for p in all["profiles"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
            {
                let elsewhere = p["gameDir"]
                    .as_str()
                    .filter(|g| !g.trim().is_empty())
                    .is_some_and(|g| Path::new(g) != dir);
                if let (false, Some(id)) = (elsewhere, p["lastVersionId"].as_str()) {
                    let used = p["lastUsed"].as_str().unwrap_or_default();
                    profiles.push((used.to_string(), id.to_string()));
                }
            }
        }
        profiles.sort_by(|a, b| b.cmp(a));
        if let Some(found) = profiles
            .iter()
            .find_map(|(_, id)| Self::of_version(dir, id))
        {
            return Some(found);
        }
        let mut versions: Vec<_> = std::fs::read_dir(dir.join("versions"))
            .ok()?
            .flatten()
            .filter_map(|e| {
                let at = e.metadata().ok()?.modified().ok()?;
                Some((at, e.file_name().to_string_lossy().into_owned()))
            })
            .collect();
        versions.sort_by(|a, b| b.cmp(a));
        versions
            .iter()
            .find_map(|(_, id)| Self::of_version(dir, id))
    }
}

/// The versions request, narrowed to what `instance` runs.
pub fn builds_request(id: &str, instance: Option<&Instance>) -> Result<Request, SourceError> {
    let mut r = files_request(id)?;
    if let Some(i) = instance {
        let list = |v: &[&str]| enc(&serde_json::json!(v).to_string());
        r.url = format!(
            "{}?loaders={}&game_versions={}&include_changelog=false",
            r.url,
            list(&i.loaders()),
            list(&[&i.version])
        );
    }
    Ok(r)
}

/// [`parse_files`] with each file's loaders, keeping only what `instance`
/// runs. The cap applies after that.
pub fn parse_builds(body: &[u8], instance: Option<&Instance>) -> Result<Vec<Build>, SourceError> {
    let versions: Vec<Version> = parse_json(body)?;
    let mut builds: Vec<Build> = versions
        .into_iter()
        .filter_map(|mut v| {
            let loaders = std::mem::take(&mut v.loaders);
            Some(Build {
                file: v.into_file()?,
                loaders,
            })
        })
        .filter(|b| instance.is_none_or(|i| i.runs(b)))
        .take(10)
        .collect();
    if let Some(b) = builds.first_mut() {
        b.file.primary = true;
    }
    Ok(builds)
}

pub fn builds(
    net: &dyn Fetch,
    id: &str,
    instance: Option<&Instance>,
) -> Result<Vec<Build>, SourceError> {
    parse_builds(
        &ok_body(net.send(&builds_request(id, instance)?)?)?,
        instance,
    )
}

pub struct Modrinth;

impl ModSource for Modrinth {
    fn source(&self) -> Source {
        Source::Modrinth
    }

    fn search(&self, net: &dyn Fetch, game: GameKey, q: &Query) -> Result<Page, SourceError> {
        parse_search(&ok_body(net.send(&search_request(game, q)?)?)?)
    }

    fn detail(&self, net: &dyn Fetch, _game: GameKey, id: &str) -> Result<ModDetail, SourceError> {
        parse_detail(&ok_body(net.send(&detail_request(id)?)?)?)
    }

    fn files(
        &self,
        net: &dyn Fetch,
        _game: GameKey,
        id: &str,
    ) -> Result<Vec<ModFile>, SourceError> {
        parse_files(&ok_body(net.send(&files_request(id)?)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mods::testing::{fixture, Fake};

    const MC: GameKey = GameKey::Modrinth("mod");

    #[test]
    fn search_builds_a_facetted_url_with_the_user_agent() {
        let r = search_request(MC, &Query::search("sodium mod")).unwrap();
        assert_eq!(
            r.url,
            "https://api.modrinth.com/v2/search?query=sodium%20mod&facets=%5B%5B%22project_type%3Amod%22%5D%5D&index=relevance&offset=0&limit=20"
        );
        assert!(r.carries_text);
        assert!(r
            .headers
            .iter()
            .any(|(n, v)| n == "user-agent" && v.starts_with("Loadout/")));
        let mut q = Query::browse(Browse::Updated);
        q.page = 2;
        let r = search_request(MC, &q).unwrap();
        assert!(r.url.contains("index=updated&offset=40"), "{}", r.url);
        assert!(!r.carries_text);
        assert!(search_request(GameKey::CurseForge(432), &q).is_err());
    }

    #[test]
    fn search_detail_and_files_parse_the_fixtures() {
        let fake = Fake::new()
            .on("/v2/search", fixture("modrinth_search.json"))
            .on(
                "/v2/project/AANobbMI/version",
                fixture("modrinth_versions.json"),
            )
            .on("/v2/project/AANobbMI", fixture("modrinth_project.json"));
        let page = Modrinth
            .search(&fake, MC, &Query::search("sodium"))
            .unwrap();
        assert_eq!(page.total, Some(2));
        assert_eq!(page.mods[0].name, "Sodium");
        assert_eq!(page.mods[0].author, "jellysquid3");
        assert_eq!(page.mods[0].downloads, 90_000_000);
        assert_eq!(page.mods[0].page_url, "https://modrinth.com/mod/sodium");
        assert_eq!(page.mods[0].updated, unix_from_iso("2026-10-01T12:00:00Z"));
        let d = Modrinth.detail(&fake, MC, "AANobbMI").unwrap();
        assert_eq!(d.summary.likes, 30_000);
        assert_eq!(d.description, "Sodium\n\nA modern rendering engine.");
        let files = Modrinth.files(&fake, MC, "AANobbMI").unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_name, "sodium-fabric-0.6.0.jar");
        assert_eq!(files[0].hash, Some(FileHash::Sha512("abc512".into())));
        assert_eq!(
            files[0].download,
            Download::Direct(
                "https://cdn.modrinth.com/data/AANobbMI/versions/x/sodium-fabric-0.6.0.jar".into()
            )
        );
        assert_eq!(files[0].deps, vec!["P7dR8mSH".to_string()]);
        assert!(Modrinth.detail(&fake, MC, "../etc").is_err());
    }

    fn version_json(id: &str, loader: &str, game: &str) -> Value {
        serde_json::json!({
            "id": id, "version_number": id, "loaders": [loader], "game_versions": [game],
            "files": [{ "url": format!("https://cdn.modrinth.com/{id}.jar"), "filename": format!("{id}.jar"), "primary": true }],
        })
    }

    #[test]
    fn a_fabric_instance_gets_only_the_matching_file() {
        let dir = crate::mods::testing::temp_config("mc-instance");
        let profiles = serde_json::json!({ "profiles": {
            "a": { "lastVersionId": "latest-release", "lastUsed": "2026-12-03T00:00:00.000Z" },
            "b": { "lastVersionId": "fabric-loader-0.15.11-1.20.1", "lastUsed": "2026-12-02T00:00:00.000Z" },
            "c": { "lastVersionId": "neoforge-21.1.77", "lastUsed": "2026-11-01T00:00:00.000Z" },
            "d": { "lastVersionId": "1.19.2-forge-43.2.0", "lastUsed": "2026-12-04T00:00:00.000Z", "gameDir": "/elsewhere" },
        }});
        std::fs::write(dir.join("launcher_profiles.json"), profiles.to_string()).unwrap();
        let instance = Instance::detect(&dir).unwrap();
        assert_eq!(instance.label(), "Fabric 1.20.1");

        // More than ten newer files for other setups come first.
        let mut all: Vec<Value> = (0..12)
            .map(|i| version_json(&format!("neo{i}"), "neoforge", "1.21.1"))
            .collect();
        all.push(version_json("neo-old", "neoforge", "1.20.1"));
        all.push(version_json("fab-new", "fabric", "1.21.1"));
        all.push(version_json("fab-fit", "fabric", "1.20.1"));
        let fake = Fake::new().on("/version", Value::Array(all).to_string());
        let sent = fake.log();
        let c = crate::mods::ModClient::new(Box::new(fake), &dir, Keys::default());
        let got = c
            .builds(
                "minecraft",
                Source::Modrinth,
                "AANobbMI",
                Some(&instance),
                0,
            )
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].file.id, "fab-fit");
        assert!(got[0].file.primary);
        assert_eq!(got[0].fits(), "Fabric · Minecraft 1.20.1");
        assert_eq!(
            sent.lock().unwrap()[0].url,
            "https://api.modrinth.com/v2/project/AANobbMI/version?loaders=%5B%22fabric%22%5D&game_versions=%5B%221.20.1%22%5D&include_changelog=false"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loaders_and_versions_are_read_from_installed_versions() {
        let dir = crate::mods::testing::temp_config("mc-versions");
        assert_eq!(Instance::detect(&dir), None);
        let label = |id: &str| Instance::of_version(&dir, id).map(|i| i.label());
        assert_eq!(
            label("1.20.1-forge-47.2.0").as_deref(),
            Some("Forge 1.20.1")
        );
        assert_eq!(
            label("neoforge-21.1.77").as_deref(),
            Some("NeoForge 1.21.1")
        );
        assert_eq!(
            label("neoforge-21.0.5-beta").as_deref(),
            Some("NeoForge 1.21")
        );
        assert_eq!(label("neoforge-26.1.0.3").as_deref(), Some("NeoForge 26.1"));
        assert_eq!(
            label("quilt-loader-0.26.0-1.20.4").as_deref(),
            Some("Quilt 1.20.4")
        );
        assert_eq!(label("1.21.1"), None);

        let custom = dir.join("versions").join("My pack");
        std::fs::create_dir_all(&custom).unwrap();
        std::fs::write(
            custom.join("My pack.json"),
            r#"{"inheritsFrom":"1.21.4","libraries":[{"name":"net.fabricmc:fabric-loader:0.16.9"}]}"#,
        )
        .unwrap();
        assert_eq!(Instance::detect(&dir).unwrap().label(), "Fabric 1.21.4");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn curseforge_tags_split_into_loaders_and_versions() {
        let body = Value::Array(vec![version_json("x", "fabric", "1.20.1")]).to_string();
        let mut file = parse_files(body.as_bytes()).unwrap().remove(0);
        file.game_versions = ["1.20.4", "Client", "NeoForge", "1.20.1"]
            .map(String::from)
            .to_vec();
        let b = Build::from_tagged(file);
        assert_eq!(b.fits(), "NeoForge · Minecraft 1.20.1–1.20.4");

        let dir = crate::mods::testing::temp_config("mc-curseforge");
        let body = serde_json::json!({ "data": [
            { "id": 1, "fileDate": "2026-10-02T00:00:00Z", "gameVersions": ["1.20.1", "Forge"] },
            { "id": 2, "fileDate": "2026-10-01T00:00:00Z", "gameVersions": ["1.20.1", "Fabric"] },
        ]});
        let fake = Fake::new().on("/files", body.to_string());
        let sent = fake.log();
        let keys = Keys {
            curseforge: Some("sk-abcdefghijklmnopqrstuv".into()),
            ..Keys::default()
        };
        let c = crate::mods::ModClient::new(Box::new(fake), &dir, keys);
        let instance = Instance {
            loader: "fabric".into(),
            version: "1.20.1".into(),
        };
        let got = c
            .builds(
                "minecraft",
                Source::CurseForge,
                "306612",
                Some(&instance),
                0,
            )
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].file.id, "2");
        assert!(got[0].file.primary);
        assert_eq!(
            sent.lock().unwrap()[0].url,
            "https://api.curseforge.com/v1/mods/306612/files?gameVersion=1.20.1&pageSize=50"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
