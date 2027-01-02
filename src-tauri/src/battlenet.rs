//! Battle.net games on this computer for the Library page.
//!
//! Detection reads the same Agent `product.db` (and Wine prefixes) as the
//! cabin through `nyx_core::battlenet`. Play hands a checked
//! `battlenet://{product}/` URI to the OS, the same scheme Battle.net's
//! agent registers. Open folder shows the install. API sign-in stays on
//! the credentials card (`battlenet_api`). Covers come from Steam's public
//! CDN when the product is also on Steam, otherwise from Blizzard's public
//! art hosts, and are kept under the Library art folder.

use std::path::{Path, PathBuf};

use nyx_core::battlenet::{self as core, BnetGame};
use serde::Serialize;

use crate::library::{self, ArtNet, Fetched, Shape};

/// One Battle.net game tile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    pub product: String,
    pub name: String,
    pub install: String,
    /// Wine prefix on Linux, when the install lives under one.
    pub prefix: Option<String>,
    /// Painted cover colour seed (same hash as the cabin).
    pub seed: u32,
    /// Any World of Warcraft product (Retail, Classic, Forever, ...).
    pub is_wow: bool,
}

/// The Battle.net half of the Library page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    /// At least one install was found.
    pub found: bool,
    pub games: Vec<Game>,
}

/// Cabin-matching display name: every WoW product is "World of Warcraft".
pub fn title(game: &BnetGame) -> String {
    if game.is_wow() {
        "World of Warcraft".into()
    } else {
        game.name()
    }
}

/// Painted cover seed; matches the cabin's `cover_seed`.
pub fn cover_seed(game: &BnetGame) -> u32 {
    game.product
        .bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32))
}

/// One tile per install folder; WoW Retail and Classic share a folder.
pub fn library_rows(games: &[BnetGame]) -> Vec<&BnetGame> {
    let mut seen = std::collections::BTreeSet::new();
    games
        .iter()
        .filter(|g| seen.insert((g.is_wow(), g.install.clone())))
        .collect()
}

fn to_game(g: &BnetGame) -> Game {
    Game {
        product: g.product.clone(),
        name: title(g),
        install: g.install.to_string_lossy().into_owned(),
        prefix: g.prefix.as_ref().map(|p| p.to_string_lossy().into_owned()),
        seed: cover_seed(g),
        is_wow: g.is_wow(),
    }
}

/// Detected Battle.net games as Library tiles.
pub fn page_from(games: Vec<BnetGame>) -> Page {
    let games: Vec<Game> = library_rows(&games).into_iter().map(to_game).collect();
    Page {
        found: !games.is_empty(),
        games,
    }
}

/// Live detection on this computer.
pub fn page() -> Page {
    page_from(core::detect())
}

const BNET_MISS_RETRY_SECS: u64 = 7 * 24 * 60 * 60;

fn shape_name(shape: Shape) -> &'static str {
    match shape {
        Shape::Tall => "tall",
        Shape::Wide => "wide",
    }
}

fn bnet_art_path(config_dir: &Path, product: &str, shape: Shape) -> PathBuf {
    config_dir
        .join(library::ART_DIR)
        .join(format!("bnet-{product}-{}", shape_name(shape)))
}

fn bnet_miss_path(config_dir: &Path, product: &str, shape: Shape) -> PathBuf {
    config_dir
        .join(library::ART_DIR)
        .join(format!("bnet-{product}-{}.miss", shape_name(shape)))
}

static ART_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn write_bytes(path: &Path, bytes: &[u8]) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let seq = ART_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_err() || std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn image_data_url(bytes: &[u8]) -> Option<String> {
    use base64::Engine as _;
    let mime = if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        "image/png"
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return None;
    };
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn read_cached(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    image_data_url(&bytes)
}

fn recent_miss(config_dir: &Path, product: &str, shape: Shape, now: u64) -> bool {
    std::fs::read_to_string(bnet_miss_path(config_dir, product, shape))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .is_some_and(|at| now.saturating_sub(at) < BNET_MISS_RETRY_SECS)
}

/// Host-checked GET used for Battle.net art.
pub struct CoverNet {
    pub config_dir: PathBuf,
}

impl ArtNet for CoverNet {
    fn get(&self, url: &str) -> Fetched {
        if !core::cover_host_ok(url) {
            return Fetched::Failed("not a Battle.net art host".into());
        }
        library::store_get(&self.config_dir, url)
    }
}

/// One Battle.net cover as a `data:` URL. Steam's Library art when the
/// product is also on Steam, then Blizzard's public art, then the kept copy.
/// `None` means the page paints initials.
pub fn cover(
    config_dir: &Path,
    steam_root: Option<&Path>,
    product: &str,
    shape: Shape,
    net: &dyn ArtNet,
    now: u64,
) -> Option<String> {
    if !product_ok(product) {
        return None;
    }
    // These share another code's art. Keeping it under that code also skips
    // the misses recorded before they had any.
    let product = match product {
        "hsb" => "hs_beta",
        "hero" => "heroes",
        "wowf" => "wow",
        other => other,
    };
    if let Some(app_id) = core::steam_app_id(product) {
        if let Some(url) = library::cover(config_dir, steam_root, app_id, shape, net, now) {
            return Some(url);
        }
    }
    if let Some(url) = read_cached(&bnet_art_path(config_dir, product, shape)) {
        return Some(url);
    }
    let other = match shape {
        Shape::Tall => Shape::Wide,
        Shape::Wide => Shape::Tall,
    };
    if let Some(url) = read_cached(&bnet_art_path(config_dir, product, other)) {
        return Some(url);
    }
    if recent_miss(config_dir, product, shape, now) {
        return None;
    }
    let tall = matches!(shape, Shape::Tall);
    let mut unreachable = false;
    for url in core::blizzard_cover_urls(product, tall)
        .iter()
        .chain(core::blizzard_cover_urls(product, !tall).iter())
    {
        match net.get(url) {
            Fetched::Bytes(bytes) => {
                let Some(data) = image_data_url(&bytes) else {
                    continue;
                };
                write_bytes(&bnet_art_path(config_dir, product, shape), &bytes);
                let _ = std::fs::remove_file(bnet_miss_path(config_dir, product, shape));
                return Some(data);
            }
            Fetched::NotFound => {}
            Fetched::Failed(_) => unreachable = true,
        }
    }
    if !unreachable {
        write_bytes(
            &bnet_miss_path(config_dir, product, shape),
            now.to_string().as_bytes(),
        );
    }
    None
}

/// A Play URI for a product code already on this computer.
pub fn play_url(product: &str) -> Result<String, String> {
    if !product_ok(product) {
        return Err("That isn't a Battle.net game.".into());
    }
    Ok(format!("battlenet://{product}/"))
}

fn product_ok(product: &str) -> bool {
    !product.is_empty()
        && product.len() <= 32
        && product
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The program and arguments that hand a `battlenet://` URI to the agent.
pub fn launcher(os: &str, url: &str) -> Option<(&'static str, Vec<String>)> {
    let product = url.strip_prefix("battlenet://")?.strip_suffix('/')?;
    if !product_ok(product) {
        return None;
    }
    match os {
        "windows" => Some((
            "cmd",
            vec!["/C".into(), "start".into(), String::new(), url.into()],
        )),
        "macos" => Some(("open", vec![url.into()])),
        "linux" | "freebsd" | "openbsd" | "netbsd" | "dragonfly" => {
            Some(("xdg-open", vec![url.into()]))
        }
        _ => None,
    }
}

fn hand_to_agent(url: &str) -> Result<(), String> {
    let (program, args) =
        launcher(std::env::consts::OS, url).ok_or("Battle.net can't be opened on this device.")?;
    let mut cmd = nyx_core::proc_util::command(program);
    cmd.args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Couldn't ask Battle.net to start the game: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Play: ask Battle.net to start a product found on this computer.
pub fn play(games: &[BnetGame], product: &str) -> Result<String, String> {
    let game = library_rows(games)
        .into_iter()
        .find(|g| g.product == product)
        .ok_or("That game isn't in this computer's Battle.net library.")?;
    let url = play_url(&game.product)?;
    if launcher(std::env::consts::OS, &url).is_none() {
        return Err("Battle.net games can't be started on this device.".into());
    }
    hand_to_agent(&url)?;
    Ok(format!("Asked Battle.net to start {}.", title(game)))
}

/// Open the install folder for a product found on this computer.
pub fn open_folder(games: &[BnetGame], product: &str) -> Result<String, String> {
    let game = library_rows(games)
        .into_iter()
        .find(|g| g.product == product)
        .ok_or("That game isn't in this computer's Battle.net library.")?;
    crate::skills::open_folder(Path::new(&game.install))?;
    Ok(format!("Opened the folder for {}.", title(game)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn wow_at(root: &Path) -> BnetGame {
        BnetGame {
            product: "wow".into(),
            install: root.to_path_buf(),
            prefix: Some(PathBuf::from("/home/user/Games/battlenet")),
        }
    }

    fn classic_at(root: &Path) -> BnetGame {
        BnetGame {
            product: "wow_classic".into(),
            install: root.to_path_buf(),
            prefix: Some(PathBuf::from("/home/user/Games/battlenet")),
        }
    }

    fn d4_at(root: &Path) -> BnetGame {
        BnetGame {
            product: "fenris".into(),
            install: root.join("d4"),
            prefix: None,
        }
    }

    #[test]
    fn a_fixture_install_gives_tiles_and_dedupes_wow() {
        let root = PathBuf::from("/home/user/Games/World of Warcraft");
        let page = page_from(vec![wow_at(&root), classic_at(&root), d4_at(&root)]);
        assert!(page.found);
        assert_eq!(page.games.len(), 2);
        assert_eq!(page.games[0].name, "World of Warcraft");
        assert_eq!(page.games[0].product, "wow");
        assert_eq!(page.games[1].name, "Diablo IV");
        assert_eq!(page.games[1].product, "fenris");
        assert_eq!(page.games[0].seed, cover_seed(&wow_at(&root)));
    }

    #[test]
    fn every_wow_tile_is_marked_as_wow() {
        let root = PathBuf::from("/home/user/Games/World of Warcraft");
        let forever = BnetGame {
            product: "wowf".into(),
            install: root.join("forever"),
            prefix: None,
        };
        let page = page_from(vec![classic_at(&root), forever, d4_at(&root)]);
        let json = serde_json::to_value(&page).unwrap();
        let marks: Vec<_> = (0..3)
            .map(|i| {
                (
                    json["games"][i]["product"].clone(),
                    json["games"][i]["isWow"].clone(),
                )
            })
            .collect();
        assert_eq!(
            marks,
            vec![
                ("wow_classic".into(), true.into()),
                ("wowf".into(), true.into()),
                ("fenris".into(), false.into()),
            ]
        );
    }

    #[test]
    fn hearthstone_and_heroes_product_codes_get_art_despite_an_old_miss() {
        let config = temp("aliases");
        for (code, name) in [("hsb", "Hearthstone"), ("hero", "Heroes of the Storm")] {
            let game = BnetGame {
                product: code.into(),
                install: config.join(code),
                prefix: None,
            };
            assert_eq!(page_from(vec![game]).games[0].name, name);
            write_bytes(&bnet_miss_path(&config, code, Shape::Tall), b"5");
            let url = core::blizzard_cover_urls(code, true)[0];
            let net = FakeNet::new(vec![(url.into(), Fetched::Bytes(JPEG.to_vec()))]);
            assert_eq!(
                cover(&config, None, code, Shape::Tall, &net, 10).as_deref(),
                Some("data:image/jpeg;base64,/9j/4AECAw==")
            );
        }
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn play_url_is_the_battlenet_scheme() {
        assert_eq!(play_url("wow").unwrap(), "battlenet://wow/");
        assert_eq!(play_url("fenris").unwrap(), "battlenet://fenris/");
        assert!(play_url("").is_err());
        assert!(play_url("../x").is_err());
        assert!(play_url("WoW").is_err());
    }

    #[test]
    fn launcher_only_accepts_checked_battlenet_uris() {
        assert!(launcher("linux", "battlenet://wow/").is_some());
        assert!(launcher("windows", "battlenet://fenris/").is_some());
        assert!(launcher("linux", "battlenet://../etc/").is_none());
        assert!(launcher("linux", "steam://rungameid/1").is_none());
        assert!(launcher("linux", "battlenet://wow").is_none());
    }

    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

    struct FakeNet {
        answers: Vec<(String, library::Fetched)>,
        asked: std::cell::RefCell<Vec<String>>,
    }

    impl FakeNet {
        fn new(answers: Vec<(String, library::Fetched)>) -> Self {
            Self {
                answers,
                asked: std::cell::RefCell::new(Vec::new()),
            }
        }
    }

    impl library::ArtNet for FakeNet {
        fn get(&self, url: &str) -> library::Fetched {
            self.asked.borrow_mut().push(url.to_string());
            self.answers
                .iter()
                .find(|(u, _)| u == url)
                .map(|(_, f)| f.clone())
                .unwrap_or(library::Fetched::NotFound)
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "grokhub-shell-bnet-{name}-{}-{}",
            std::process::id(),
            nyx_core::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn a_wow_cover_comes_from_blizzard_and_is_cached() {
        let config = temp("wow");
        let tall = core::blizzard_cover_urls("wow", true)[0];
        let net = FakeNet::new(vec![(tall.into(), library::Fetched::Bytes(JPEG.to_vec()))]);
        let got = cover(&config, None, "wow", library::Shape::Tall, &net, 10);
        assert_eq!(got.as_deref(), Some("data:image/jpeg;base64,/9j/4AECAw=="));
        assert_eq!(net.asked.borrow().as_slice(), &[tall.to_string()]);
        let offline = FakeNet::new(Vec::new());
        assert_eq!(
            cover(&config, None, "wow", library::Shape::Tall, &offline, 20).as_deref(),
            Some("data:image/jpeg;base64,/9j/4AECAw==")
        );
        assert_eq!(offline.asked.borrow().len(), 0);
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn a_classic_cover_falls_back_when_the_first_url_404s() {
        let config = temp("classic");
        let urls = core::blizzard_cover_urls("wow_classic", true);
        let net = FakeNet::new(vec![
            (urls[0].into(), library::Fetched::NotFound),
            (urls[1].into(), library::Fetched::Bytes(JPEG.to_vec())),
        ]);
        let got = cover(&config, None, "wow_classic", library::Shape::Tall, &net, 10);
        assert_eq!(got.as_deref(), Some("data:image/jpeg;base64,/9j/4AECAw=="));
        assert_eq!(
            *net.asked.borrow(),
            vec![urls[0].to_string(), urls[1].to_string()]
        );
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn a_diablo_cover_uses_steams_library_art() {
        let config = temp("fenris");
        let steam_tall =
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2344520/library_600x900_2x.jpg";
        let net = FakeNet::new(vec![(
            steam_tall.into(),
            library::Fetched::Bytes(JPEG.to_vec()),
        )]);
        let got = cover(&config, None, "fenris", library::Shape::Tall, &net, 10);
        assert_eq!(got.as_deref(), Some("data:image/jpeg;base64,/9j/4AECAw=="));
        assert_eq!(net.asked.borrow()[0], steam_tall);
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn cover_refuses_a_bad_product_code() {
        let config = temp("bad");
        let net = FakeNet::new(Vec::new());
        assert_eq!(
            cover(&config, None, "../x", library::Shape::Tall, &net, 1),
            None
        );
        assert_eq!(net.asked.borrow().len(), 0);
        let _ = std::fs::remove_dir_all(config);
    }

    #[test]
    fn play_refuses_a_product_that_isnt_installed() {
        let root = PathBuf::from("/home/user/Games/World of Warcraft");
        let games = vec![wow_at(&root)];
        assert_eq!(
            play(&games, "fenris"),
            Err("That game isn't in this computer's Battle.net library.".into())
        );
    }
}
