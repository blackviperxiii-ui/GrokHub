//! Battle.net games on this PC, read from disk only.
//!
//! On Windows the Battle.net app keeps its install list in
//! `C:\ProgramData\Battle.net\Agent\product.db`, and on macOS in
//! `/Users/Shared/Battle.net/Agent/product.db`. On Linux, Battle.net runs
//! inside a Wine prefix (plain Wine, Lutris, Bottles, Heroic, Faugus, or a
//! Steam non-Steam shortcut through Proton), so the same file sits under that
//! prefix's `drive_c`. Each prefix found is read the same way, and the
//! default WoW folders are checked too for an install the database doesn't
//! list (a copied folder, a database that failed to parse).
//!
//! Nothing here starts, opens a handle to, or reads the memory of any game or
//! launcher process; it reads files on disk and nothing else.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A Battle.net game found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BnetGame {
    /// Battle.net's product code (`wow`, `wow_classic`, `fenris`, ...).
    pub product: String,
    /// The install folder on this machine's file system.
    pub install: PathBuf,
    /// The Wine prefix it lives in, on Linux.
    pub prefix: Option<PathBuf>,
}

impl BnetGame {
    /// The game's display name.
    pub fn name(&self) -> String {
        product_name(&self.product)
            .map(str::to_owned)
            .unwrap_or_else(|| self.product.clone())
    }

    /// Whether this is one of the World of Warcraft products.
    pub fn is_wow(&self) -> bool {
        is_wow_product(&self.product)
    }
}

/// The display name for the product codes worth showing.
pub fn product_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "wow" => "World of Warcraft",
        "wow_classic" => "World of Warcraft Classic",
        "wow_classic_era" => "World of Warcraft Classic Era",
        "wowf" => "World of Warcraft: Forever",
        "wow_classic_ptr" | "wowt" | "wowxptr" | "wow_beta" | "wowz" => {
            "World of Warcraft (test realm)"
        }
        "pro" => "Overwatch 2",
        "fenris" => "Diablo IV",
        "osi" => "Diablo II: Resurrected",
        "d3" | "diablo3" => "Diablo III",
        "anbs" => "Diablo Immortal",
        "hs_beta" | "hsb" => "Hearthstone",
        "heroes" | "hero" => "Heroes of the Storm",
        "s1" => "StarCraft Remastered",
        "s2" => "StarCraft II",
        "w3" => "Warcraft III: Reforged",
        "rtro" => "Blizzard Arcade Collection",
        "wlby" => "Crash Bandicoot 4",
        "viper" => "Call of Duty: Black Ops 4",
        "odin" => "Call of Duty: Modern Warfare",
        "lazr" => "Call of Duty: Modern Warfare II",
        "zeus" => "Call of Duty: Black Ops Cold War",
        "fore" => "Call of Duty: Vanguard",
        "auks" => "Call of Duty",
        "gryphon" => "Warcraft Rumble",
        _ => return None,
    })
}

pub fn is_wow_product(code: &str) -> bool {
    matches!(code, "wow" | "wowf" | "wowz") || code.starts_with("wow_") || code.starts_with("wowt")
}

/// Steam app id when this Battle.net product is also sold on Steam, so the
/// Library can reuse Steam's public portrait and header (no key).
pub fn steam_app_id(product: &str) -> Option<u32> {
    Some(match product {
        "fenris" => 2_344_520,
        "pro" => 2_357_570,
        "osi" => 2_536_520,
        "wlby" => 1_378_990,
        "odin" => 2_000_950,
        "lazr" => 3_595_230,
        "zeus" => 1_985_810,
        "fore" => 1_985_820,
        "auks" | "viper" => 1_938_090,
        _ => return None,
    })
}

fn classic_wow(code: &str) -> bool {
    code.contains("classic")
}

/// Official Blizzard (or Steam, for Call of Duty: Black Ops 4) art URLs,
/// best first. No API key. Tall prefers a portrait when one exists.
pub fn blizzard_cover_urls(product: &str, tall: bool) -> &'static [&'static str] {
    if classic_wow(product) {
        return if tall {
            WOW_CLASSIC_TALL
        } else {
            WOW_CLASSIC_WIDE
        };
    }
    // wowxptr is PTR as well, but `is_wow_product` only matches wowt / wow_*.
    if is_wow_product(product) || product.starts_with("wowx") {
        return if tall { WOW_TALL } else { WOW_WIDE };
    }
    match (product, tall) {
        ("fenris", true) => FENRIS_TALL,
        ("fenris", false) => FENRIS_WIDE,
        ("pro", true) => PRO_TALL,
        ("pro", false) => PRO_WIDE,
        ("osi", true) => OSI_TALL,
        ("osi", false) => OSI_WIDE,
        ("d3" | "diablo3", true) => D3_TALL,
        ("d3" | "diablo3", false) => D3_WIDE,
        ("anbs", true) => ANBS_TALL,
        ("anbs", false) => ANBS_WIDE,
        ("hs_beta" | "hsb", true) => HS_TALL,
        ("hs_beta" | "hsb", false) => HS_WIDE,
        ("heroes" | "hero", true) => HEROES_TALL,
        ("heroes" | "hero", false) => HEROES_WIDE,
        ("s1", true) => S1_TALL,
        ("s1", false) => S1_WIDE,
        ("s2", true) => S2_TALL,
        ("s2", false) => S2_WIDE,
        ("w3", true) => W3_TALL,
        ("w3", false) => W3_WIDE,
        ("rtro", true) => RTRO_TALL,
        ("rtro", false) => RTRO_WIDE,
        ("wlby", true) => WLBY_TALL,
        ("wlby", false) => WLBY_WIDE,
        ("viper", true) => VIPER_TALL,
        ("viper", false) => VIPER_WIDE,
        ("odin", true) => ODIN_TALL,
        ("odin", false) => ODIN_WIDE,
        ("lazr", true) => LAZR_TALL,
        ("lazr", false) => LAZR_WIDE,
        ("zeus", true) => ZEUS_TALL,
        ("zeus", false) => ZEUS_WIDE,
        ("fore", true) => FORE_TALL,
        ("fore", false) => FORE_WIDE,
        ("auks", true) => AUKS_TALL,
        ("auks", false) => AUKS_WIDE,
        ("gryphon", true) => GRYPHON_TALL,
        ("gryphon", false) => GRYPHON_WIDE,
        _ => &[],
    }
}

/// Hosts the Library may fetch Battle.net art from.
pub fn cover_host_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    matches!(
        host,
        "blz-contentstack-images.akamaized.net"
            | "bnetproduct-a.akamaihd.net"
            | "news.blizzard.com"
            | "store.steampowered.com"
    ) || (!host.contains(['@', ':']) && host.ends_with(".steamstatic.com"))
}

const WOW_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/bltb5a24e5ab1e2cfb0/6a88e3589b942efdb6f74110/wow-thumbnail-homepage.jpg",
    "https://bnetproduct-a.akamaihd.net//fe4/e09d3a01538f92686e2d7e30dc89ee1e-prod-mobile-bg.jpg",
];
const WOW_WIDE: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt95337a370ecaa8b8/6ab1bdcb4b66aa5dac91d54b/BG_Masthead_3_2600.jpg",
    "https://bnetproduct-a.akamaihd.net//fe4/e09d3a01538f92686e2d7e30dc89ee1e-prod-mobile-bg.jpg",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/bltb5a24e5ab1e2cfb0/6a88e3589b942efdb6f74110/wow-thumbnail-homepage.jpg",
];
const WOW_CLASSIC_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt8b3f311b12c5b391/6a9222612437ed42f9d486c2/wow-classic.png",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/bltb5a24e5ab1e2cfb0/6a88e3589b942efdb6f74110/wow-thumbnail-homepage.jpg",
];
const WOW_CLASSIC_WIDE: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt8b3f311b12c5b391/6a9222612437ed42f9d486c2/wow-classic.png",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt95337a370ecaa8b8/6ab1bdcb4b66aa5dac91d54b/BG_Masthead_3_2600.jpg",
];
const FENRIS_TALL: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2344520/library_600x900_2x.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2344520/library_600x900.jpg",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt7e63ffa7acc28b95/692f34c7826cf18bafcedc51/d4-open-graph_001.jpg",
];
const FENRIS_WIDE: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2344520/header.jpg",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt7e63ffa7acc28b95/692f34c7826cf18bafcedc51/d4-open-graph_001.jpg",
];
const PRO_TALL: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2357570/library_600x900_2x.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2357570/library_600x900.jpg",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt2477dcaf4ebd440c/blt45586c965db08717/6823abc24dee72d806fff5e2/OpenGraph.jpg",
];
const PRO_WIDE: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2357570/header.jpg",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt2477dcaf4ebd440c/blt45586c965db08717/6823abc24dee72d806fff5e2/OpenGraph.jpg",
];
const OSI_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt185726ac34f99175/698100271279400c31d2c641/infernal_OG.webp",
];
const OSI_WIDE: &[&str] = OSI_TALL;
const D3_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blte3178c04d93773f1/67ce27f440e6651e27e17582/og_image.webp?imwidth=800",
    "https://bnetproduct-a.akamaihd.net//fad/6a06a79f8b1134a80d794dc24c9cd2d1-prod-mobile-bg.jpg",
];
const D3_WIDE: &[&str] = D3_TALL;
const ANBS_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt99d398f5d19bd01b/6b10ad2d183c784b9374e47f/DI_RIF_OG-Image@2x_enUS.jpg",
    "https://news.blizzard.com/images/thumbnails/social-sharing-diablo-immortal.jpg",
];
const ANBS_WIDE: &[&str] = ANBS_TALL;
const HS_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/bltc965041283bac56c/bltb63724ed0240c11c/64bea534c08ccabec09b2915/Showcase.jpg",
    "https://blz-contentstack-images.akamaized.net/v3/assets/bltc965041283bac56c/blt2a00940d7f28339b/64bea585e26c5443e04bc2a4/Masthead.png",
];
const HS_WIDE: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/bltc965041283bac56c/blt2a00940d7f28339b/64bea585e26c5443e04bc2a4/Masthead.png",
    "https://blz-contentstack-images.akamaized.net/v3/assets/bltc965041283bac56c/bltb63724ed0240c11c/64bea534c08ccabec09b2915/Showcase.jpg",
];
const HEROES_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt8c01f980b76eb350/67ce291560fcdc2c6cfed487/og_image.webp",
];
const HEROES_WIDE: &[&str] = HEROES_TALL;
const S1_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt9cbae43d0642e6ba/6a9b42028102310ecb81e0e3/OG_Image.png?imwidth=800",
];
const S1_WIDE: &[&str] = S1_TALL;
const S2_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/bltbe2068a317e02d9f/6966bac0fb2fd910dbda4a26/og_image.webp",
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt47620dd0ad424ebb/6a2c6b4a7a1ef4aa3fcbc23d/overview_thumbnail.png",
];
const S2_WIDE: &[&str] = S2_TALL;
const W3_TALL: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt806d59ff0b4e0508/6aa88158ad9209ba7f5629ef/rebirth_og.png",
    "https://bnetproduct-a.akamaihd.net//5f/3d885e4077747a04a646186a17607769-WC3R_2020_Orc_Art_Shop_Product_Page_Assets_prod-card-vert_TS03.jpg",
];
const W3_WIDE: &[&str] = &[
    "https://blz-contentstack-images.akamaized.net/v3/assets/blt9c12f249ac15c7ec/blt806d59ff0b4e0508/6aa88158ad9209ba7f5629ef/rebirth_og.png",
];
const RTRO_TALL: &[&str] =
    &["https://news.blizzard.com/images/thumbnails/social-sharing-blizzard.jpg"];
const RTRO_WIDE: &[&str] = RTRO_TALL;
const WLBY_TALL: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1378990/library_600x900_2x.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1378990/library_600x900.jpg",
];
const WLBY_WIDE: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1378990/header.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1378990/capsule_616x353.jpg",
];
const VIPER_TALL: &[&str] = AUKS_TALL;
const VIPER_WIDE: &[&str] = AUKS_WIDE;
const ODIN_TALL: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2000950/library_600x900_2x.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2000950/library_600x900.jpg",
    "https://bnetproduct-a.akamaihd.net//5e/294eb830c6db1959b3db3b4cbbcfe7fc-_Kronos-Bnet_Game-Card_Product_Vert-700x850.jpg",
];
const ODIN_WIDE: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2000950/header.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2000950/capsule_616x353.jpg",
];
const LAZR_TALL: &[&str] = AUKS_TALL;
const LAZR_WIDE: &[&str] = AUKS_WIDE;
const ZEUS_TALL: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985810/library_600x900_2x.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985810/library_600x900.jpg",
];
const ZEUS_WIDE: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985810/header.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985810/capsule_616x353.jpg",
];
const FORE_TALL: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985820/library_600x900_2x.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985820/library_600x900.jpg",
    "https://bnetproduct-a.akamaihd.net//6a/238445d222b2b650eec86a37e4c2ba67-CODVG_Reveal_Ultimate_Keyart_Textless-Bnet-Shop_Card_Product_Vert-700x850_02a.jpg",
];
const FORE_WIDE: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985820/header.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1985820/capsule_616x353.jpg",
];
const AUKS_TALL: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1938090/library_600x900_2x.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1938090/library_600x900.jpg",
];
const AUKS_WIDE: &[&str] = &[
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1938090/header.jpg",
    "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1938090/capsule_616x353.jpg",
];
const GRYPHON_TALL: &[&str] =
    &["https://news.blizzard.com/images/thumbnails/social-sharing-warcraft-rumble.jpg"];
const GRYPHON_WIDE: &[&str] = GRYPHON_TALL;

/// Battle.net's own entries in the database, not games.
fn is_launcher_product(code: &str) -> bool {
    matches!(code, "agent" | "bna" | "battle.net" | "bts")
}

// ------------------------------------------------------------- product.db

/// One protobuf field as it sits in the bytes.
enum Field<'a> {
    Varint,
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(buf: &[u8], at: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *buf.get(*at)?;
        *at += 1;
        out |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(out);
        }
    }
    None
}

/// The fields of one protobuf message, in order. `None` when the bytes are
/// not a well-formed message, so a different file never yields junk.
fn fields(buf: &[u8]) -> Option<Vec<(u64, Field<'_>)>> {
    let mut at = 0;
    let mut out = Vec::new();
    while at < buf.len() {
        let key = varint(buf, &mut at)?;
        let (num, wire) = (key >> 3, key & 7);
        if num == 0 {
            return None;
        }
        let field = match wire {
            0 => {
                varint(buf, &mut at)?;
                Field::Varint
            }
            1 => {
                at = at.checked_add(8).filter(|&e| e <= buf.len())?;
                Field::Fixed
            }
            2 => {
                let len = usize::try_from(varint(buf, &mut at)?).ok()?;
                let end = at.checked_add(len).filter(|&e| e <= buf.len())?;
                let bytes = &buf[at..end];
                at = end;
                Field::Bytes(bytes)
            }
            5 => {
                at = at.checked_add(4).filter(|&e| e <= buf.len())?;
                Field::Fixed
            }
            _ => return None,
        };
        out.push((num, field));
    }
    Some(out)
}

fn text(bytes: &[u8]) -> Option<String> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// The installs `product.db` lists: (product code, install path as Windows
/// wrote it). The file is the Agent's `Database` message: field 1 repeats a
/// `ProductInstall` (uid = 1, product code = 2, user settings = 3), and the
/// settings' field 1 is the install path.
pub fn parse_product_db(buf: &[u8]) -> Vec<(String, String)> {
    let Some(top) = fields(buf) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (num, f) in top {
        let (1, Field::Bytes(install)) = (num, f) else {
            continue;
        };
        let Some(inner) = fields(install) else {
            continue;
        };
        let mut uid = None;
        let mut code = None;
        let mut path = None;
        for (n, f) in inner {
            match (n, f) {
                (1, Field::Bytes(b)) => uid = text(b),
                (2, Field::Bytes(b)) => code = text(b),
                (3, Field::Bytes(b)) => {
                    path = fields(b).and_then(|s| {
                        s.into_iter().find_map(|(n, f)| match (n, f) {
                            (1, Field::Bytes(b)) => text(b),
                            _ => None,
                        })
                    });
                }
                _ => {}
            }
        }
        if let (Some(code), Some(path)) = (code.or(uid), path) {
            out.push((code, path));
        }
    }
    out
}

/// Where a Windows path from inside a Wine prefix is on this file system.
/// `C:` is the prefix's `drive_c`; other letters go through `dosdevices`.
/// `None` for a path with no drive letter.
pub fn wine_path(prefix: &Path, win: &str) -> Option<PathBuf> {
    let win = win.replace('\\', "/");
    let mut chars = win.chars();
    let letter = chars.next()?.to_ascii_lowercase();
    if !letter.is_ascii_alphabetic() || chars.next() != Some(':') {
        return None;
    }
    let rest = win[2..].trim_start_matches('/');
    let drive = if letter == 'c' {
        prefix.join("drive_c")
    } else {
        // Pushed as text: joining `d:` on Windows would read it as a drive
        // and drop the prefix.
        let mut dir = prefix.join("dosdevices").into_os_string();
        dir.push(format!("/{letter}:"));
        PathBuf::from(dir)
    };
    Some(
        rest.split('/')
            .filter(|s| !s.is_empty())
            .fold(drive, |p, s| p.join(s)),
    )
}

// ---------------------------------------------------------- Wine prefixes

/// Folders that hold Wine prefixes (each child is a prefix), for a home
/// folder.
fn prefix_parents(home: &Path) -> Vec<PathBuf> {
    let share = home.join(".local").join("share");
    let flatpak = |app: &str, rest: &[&str]| {
        rest.iter()
            .fold(home.join(".var").join("app").join(app), |p, s| p.join(s))
    };
    vec![
        // Lutris installs each game in ~/Games/<slug> by default.
        home.join("Games"),
        home.join("Games")
            .join("Heroic")
            .join("Prefixes")
            .join("default"),
        home.join("Games").join("Heroic").join("Prefixes"),
        home.join("Games").join("lutris"),
        share.join("bottles").join("bottles"),
        flatpak("com.usebottles.bottles", &["data", "bottles", "bottles"]),
        flatpak("net.lutris.Lutris", &["data", "lutris", "runners"]),
        home.join("Games").join("faugus"),
        share.join("faugus-launcher").join("prefixes"),
        share.join("wineprefixes"),
        home.join(".PlayOnLinux").join("wineprefix"),
    ]
}

fn is_prefix(dir: &Path) -> bool {
    dir.join("drive_c").is_dir()
}

/// Prefixes the launchers' own game configs name, for prefixes kept outside
/// their default folders: Lutris `games/*.yml` (`prefix: /path`) and Heroic
/// `GamesConfig/*.json` (`"winePrefix": "/path"`). Read as text, line by
/// line; nothing in them is run.
fn configured_prefixes(home: &Path) -> Vec<PathBuf> {
    let config = home.join(".config");
    let dirs = [
        (config.join("lutris").join("games"), "prefix:"),
        (home.join(".local/share/lutris/games"), "prefix:"),
        (config.join("heroic").join("GamesConfig"), "\"winePrefix\":"),
        (
            home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic/GamesConfig"),
            "\"winePrefix\":",
        ),
    ];
    let mut out = Vec::new();
    for (dir, key) in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            // Config files are small; a big one isn't a launcher config.
            if e.metadata().map_or(true, |m| m.len() > 256 * 1024) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            for line in text.lines() {
                let Some(rest) = line.trim().strip_prefix(key) else {
                    continue;
                };
                let v = rest
                    .trim()
                    .trim_end_matches(',')
                    .trim()
                    .trim_matches(['"', '\'']);
                let v = v
                    .strip_prefix("~/")
                    .map_or_else(|| PathBuf::from(v), |r| home.join(r));
                if v.is_absolute() {
                    out.push(v);
                }
            }
        }
    }
    out
}

/// The Wine prefixes under a home folder, the ones the launchers' configs
/// name, and the Steam library folders' (Proton keeps one per app under
/// `steamapps/compatdata/<id>/pfx`).
pub fn wine_prefixes(home: &Path, steam_libraries: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: BTreeSet<PathBuf> = BTreeSet::new();
    for p in configured_prefixes(home) {
        if is_prefix(&p) {
            out.insert(p);
        }
    }
    for direct in [home.join(".wine"), home.join("Games").join("battlenet")] {
        if is_prefix(&direct) {
            out.insert(direct);
        }
    }
    let mut children = |parent: &Path, pfx: Option<&str>| {
        let Ok(rd) = std::fs::read_dir(parent) else {
            return;
        };
        for e in rd.flatten() {
            let mut dir = e.path();
            if let Some(p) = pfx {
                dir = dir.join(p);
            }
            if is_prefix(&dir) {
                out.insert(dir);
            }
        }
    };
    for parent in prefix_parents(home) {
        children(&parent, None);
    }
    for lib in steam_libraries {
        children(&lib.join("steamapps").join("compatdata"), Some("pfx"));
    }
    out.into_iter().collect()
}

// ------------------------------------------------------------- the finder

/// Default WoW folders, relative to a Windows drive root.
const WOW_DEFAULT_DIRS: [&str; 2] = [
    "Program Files (x86)/World of Warcraft",
    "Program Files/World of Warcraft",
];

fn join_rel(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |p, s| p.join(s))
}

/// Whether a folder looks like a WoW install: Blizzard's `.build.info` or a
/// flavor folder with a game exe.
pub fn looks_like_wow(dir: &Path) -> bool {
    dir.join(".build.info").is_file() || !wow_flavors(dir).is_empty()
}

/// The games one `product.db` and the default WoW folders under one drive
/// root give. `map` turns a path the database lists into one on this machine.
fn games_from(
    db: &Path,
    drive_root: &Path,
    wow_dirs: &[&str],
    prefix: Option<&Path>,
    map: &dyn Fn(&str) -> Option<PathBuf>,
) -> Vec<BnetGame> {
    let mut out = Vec::new();
    if let Ok(buf) = std::fs::read(db) {
        for (code, win) in parse_product_db(&buf) {
            if is_launcher_product(&code) {
                continue;
            }
            let Some(install) = map(&win) else {
                continue;
            };
            if install.is_dir() {
                out.push(BnetGame {
                    product: code,
                    install,
                    prefix: prefix.map(Path::to_path_buf),
                });
            }
        }
    }
    for rel in wow_dirs {
        let dir = join_rel(drive_root, rel);
        if looks_like_wow(&dir) && !out.iter().any(|g| g.install == dir) {
            out.push(BnetGame {
                product: "wow".into(),
                install: dir,
                prefix: prefix.map(Path::to_path_buf),
            });
        }
    }
    out
}

const AGENT_DB: &str = "ProgramData/Battle.net/Agent/product.db";

/// Battle.net games in each Wine prefix.
///
/// Installs are kept by their real path: several prefixes (a Lutris one, a
/// Proton one) often reach one shared game folder through their own drive
/// links or a symlinked `~/Games`, and that folder is one game, not one per
/// prefix.
pub fn find_in_prefixes(prefixes: &[PathBuf]) -> Vec<BnetGame> {
    let mut out = Vec::new();
    for prefix in prefixes {
        let drive_c = prefix.join("drive_c");
        let map = |win: &str| wine_path(prefix, win);
        out.extend(games_from(
            &join_rel(&drive_c, AGENT_DB),
            &drive_c,
            &WOW_DEFAULT_DIRS,
            Some(prefix),
            &map,
        ));
    }
    // Wine prefixes are a Linux and macOS thing. On Windows, canonicalize
    // turns a path into a `\\?\` verbatim one, which is no use to show.
    #[cfg(unix)]
    for g in &mut out {
        if let Ok(real) = std::fs::canonicalize(&g.install) {
            g.install = real;
        }
    }
    dedupe(out)
}

/// Battle.net games on a Windows machine whose system drive is `drive_root`
/// (`C:\`).
pub fn find_on_windows(drive_root: &Path) -> Vec<BnetGame> {
    let map = |win: &str| Some(PathBuf::from(win));
    dedupe(games_from(
        &join_rel(drive_root, AGENT_DB),
        drive_root,
        &WOW_DEFAULT_DIRS,
        None,
        &map,
    ))
}

const MAC_AGENT_DB: &str = "Users/Shared/Battle.net/Agent/product.db";
const MAC_WOW_DIRS: [&str; 1] = ["Applications/World of Warcraft"];

/// Battle.net games on a Mac whose file system root is `root` (`/`). The
/// database lists absolute paths such as `/Applications/Hearthstone`.
pub fn find_on_macos(root: &Path) -> Vec<BnetGame> {
    let map = |listed: &str| {
        let rest = listed.strip_prefix('/')?;
        let mut path = root.to_path_buf();
        path.extend(rest.split('/').filter(|s| !s.is_empty()));
        Some(path)
    };
    dedupe(games_from(
        &join_rel(root, MAC_AGENT_DB),
        root,
        &MAC_WOW_DIRS,
        None,
        &map,
    ))
}

/// One entry per install folder; the database's product code wins over the
/// default-folder guess. Every WoW product in one folder (Retail, PTR,
/// Classic) is one game, kept under `wow` when that is one of them; its
/// flavors come from the folder.
fn dedupe(mut games: Vec<BnetGame>) -> Vec<BnetGame> {
    games.sort_by_key(|g| g.product != "wow");
    let mut seen = BTreeSet::new();
    let mut out: Vec<BnetGame> = games
        .into_iter()
        .filter(|g| {
            let product = if g.is_wow() {
                "wow"
            } else {
                g.product.as_str()
            };
            seen.insert((g.install.clone(), product.to_owned()))
        })
        .collect();
    out.sort_by(|a, b| a.name().cmp(&b.name()).then(a.install.cmp(&b.install)));
    out
}

/// This machine's Battle.net games.
pub fn detect() -> Vec<BnetGame> {
    if cfg!(windows) {
        let drive = std::env::var_os("SystemDrive")
            .map(|d| PathBuf::from(format!("{}\\", d.to_string_lossy())))
            .unwrap_or_else(|| PathBuf::from("C:\\"));
        return find_on_windows(&drive);
    }
    let mut games = if cfg!(target_os = "macos") {
        find_on_macos(Path::new("/"))
    } else {
        Vec::new()
    };
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let libraries = crate::steam::detect_root()
            .map(|root| crate::steam::library_folders(&root))
            .unwrap_or_default();
        games.extend(find_in_prefixes(&wine_prefixes(&home, &libraries)));
    }
    dedupe(games)
}

// ---------------------------------------------------------------- flavors

/// One WoW game folder inside an install (`_retail_`, `_classic_`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WowFlavor {
    Retail,
    /// Mists of Pandaria Classic, in `_classic_`.
    Classic,
    /// Burning Crusade Classic Anniversary, in `_anniversary_`.
    Anniversary,
    ClassicEra,
    /// WoW Forever (`wowf`), in `_forever_`.
    Forever,
    Ptr,
    /// The experimental PTR.
    Xptr,
    ClassicPtr,
    ClassicEraPtr,
    Beta,
    ClassicBeta,
}

impl WowFlavor {
    pub const ALL: [WowFlavor; 11] = [
        WowFlavor::Retail,
        WowFlavor::Classic,
        WowFlavor::Anniversary,
        WowFlavor::ClassicEra,
        WowFlavor::Forever,
        WowFlavor::Ptr,
        WowFlavor::Xptr,
        WowFlavor::ClassicPtr,
        WowFlavor::ClassicEraPtr,
        WowFlavor::Beta,
        WowFlavor::ClassicBeta,
    ];

    /// The folder under the install root.
    pub fn folder(self) -> &'static str {
        match self {
            WowFlavor::Retail => "_retail_",
            WowFlavor::Classic => "_classic_",
            WowFlavor::Anniversary => "_anniversary_",
            WowFlavor::ClassicEra => "_classic_era_",
            WowFlavor::Forever => "_forever_",
            WowFlavor::Ptr => "_ptr_",
            WowFlavor::Xptr => "_xptr_",
            WowFlavor::ClassicPtr => "_classic_ptr_",
            WowFlavor::ClassicEraPtr => "_classic_era_ptr_",
            WowFlavor::Beta => "_beta_",
            WowFlavor::ClassicBeta => "_classic_beta_",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            WowFlavor::Retail => "Retail",
            WowFlavor::Classic => "Classic",
            WowFlavor::Anniversary => "Anniversary",
            WowFlavor::ClassicEra => "Classic Era",
            WowFlavor::Forever => "Forever",
            WowFlavor::Ptr => "PTR",
            WowFlavor::Xptr => "Experimental PTR",
            WowFlavor::ClassicPtr => "Classic PTR",
            WowFlavor::ClassicEraPtr => "Classic Era PTR",
            WowFlavor::Beta => "Beta",
            WowFlavor::ClassicBeta => "Classic Beta",
        }
    }

    /// The game exes this flavor runs as, lowercase.
    pub fn exes(self) -> &'static [&'static str] {
        match self {
            WowFlavor::Retail | WowFlavor::Forever => &["wow.exe", "wow-64.exe"],
            WowFlavor::Classic
            | WowFlavor::Anniversary
            | WowFlavor::ClassicEra
            | WowFlavor::ClassicPtr
            | WowFlavor::ClassicEraPtr => &["wowclassic.exe", "wowclassict.exe"],
            WowFlavor::Ptr | WowFlavor::Xptr => &["wowt.exe"],
            WowFlavor::Beta => &["wowb.exe"],
            WowFlavor::ClassicBeta => &["wowclassicb.exe"],
        }
    }

    /// Where this flavor's game folder is under an install root.
    pub fn dir(self, install: &Path) -> PathBuf {
        install.join(self.folder())
    }
}

fn has_exe(dir: &Path, exes: &[&str]) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            exes.contains(&n.as_str())
        })
    })
}

/// Whether a flavor folder holds the macOS game bundle (`World of
/// Warcraft.app`, `World of Warcraft Classic.app`).
fn has_mac_app(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("world of warcraft") && n.ends_with(".app") && !n.contains("launcher")
        })
    })
}

/// The flavors installed under a WoW install root: each flavor folder that
/// holds its game exe or macOS app, or the `Interface` / `WTF` folders the
/// game makes on first run.
pub fn wow_flavors(install: &Path) -> Vec<WowFlavor> {
    WowFlavor::ALL
        .into_iter()
        .filter(|f| {
            let dir = f.dir(install);
            dir.is_dir()
                && (has_exe(&dir, f.exes())
                    || has_mac_app(&dir)
                    || dir.join("Interface").is_dir()
                    || dir.join("WTF").is_dir())
        })
        .collect()
}

/// Whether a command line runs `exe` (lowercase): the exe is a path segment
/// that ends the program part, as in `C:\...\_retail_\Wow.exe -launch`.
/// Paths hold spaces (`Program Files (x86)`), so the line isn't split on
/// them; the exe has to end the line or be followed by a space.
fn cmdline_runs(cmdline: &str, exe: &str) -> bool {
    let line = cmdline.replace('\0', " ").to_ascii_lowercase();
    line.match_indices(exe).any(|(at, _)| {
        let before_ok = at == 0 || matches!(line.as_bytes()[at - 1], b'\\' | b'/' | b' ' | b'"');
        let after = line.as_bytes().get(at + exe.len());
        before_ok && matches!(after, None | Some(b' ' | b'"'))
    })
}

/// The WoW flavor a process list shows running, from each process's name
/// and command line. Wine and Proton cut a process name to 15 bytes and run
/// the game as `<path>\Wow.exe`, so both are checked. Classic flavors share
/// one exe name, as Retail and Forever do; when the command line shows the
/// flavor folder (`\_anniversary_\WowClassic.exe`) that flavor is the one,
/// otherwise it reports as Classic or Retail and [`running_flavor_dir`]
/// picks the folder.
pub fn wow_running(procs: &[(String, String)]) -> Option<WowFlavor> {
    [
        WowFlavor::Retail,
        WowFlavor::Classic,
        WowFlavor::Ptr,
        WowFlavor::Beta,
        WowFlavor::ClassicBeta,
    ]
    .into_iter()
    .find_map(|f| {
        let (_, cmdline) = procs.iter().find(|(comm, cmdline)| {
            f.exes()
                .iter()
                .any(|exe| comm.eq_ignore_ascii_case(exe) || cmdline_runs(cmdline, exe))
        })?;
        let line = cmdline.to_ascii_lowercase().replace('\\', "/");
        let by_folder = WowFlavor::ALL
            .into_iter()
            .find(|g| g.exes() == f.exes() && line.contains(&format!("/{}/", g.folder())));
        Some(by_folder.unwrap_or(f))
    })
}

/// The installed flavor folder a running exe belongs to. A Classic exe
/// matches Classic, then Anniversary, Classic Era and the Classic PTRs,
/// whichever exists. `Wow.exe` matches Retail, then Forever.
pub fn running_flavor_dir(install: &Path, running: WowFlavor) -> Option<(WowFlavor, PathBuf)> {
    let installed = wow_flavors(install);
    let order: &[WowFlavor] = match running {
        WowFlavor::Classic
        | WowFlavor::Anniversary
        | WowFlavor::ClassicEra
        | WowFlavor::ClassicPtr
        | WowFlavor::ClassicEraPtr => &[
            WowFlavor::Classic,
            WowFlavor::Anniversary,
            WowFlavor::ClassicEra,
            WowFlavor::ClassicPtr,
            WowFlavor::ClassicEraPtr,
        ],
        WowFlavor::Retail | WowFlavor::Forever => &[WowFlavor::Retail, WowFlavor::Forever],
        WowFlavor::Ptr | WowFlavor::Xptr => &[WowFlavor::Ptr, WowFlavor::Xptr],
        WowFlavor::Beta => &[WowFlavor::Beta],
        WowFlavor::ClassicBeta => &[WowFlavor::ClassicBeta],
    };
    // The exact flavor first, when the command line named its folder.
    std::iter::once(&running)
        .chain(order)
        .find(|f| installed.contains(f))
        .map(|f| (*f, f.dir(install)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "loadout-bnet-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    // Minimal protobuf writer for the fixtures.
    fn key(num: u64, wire: u64, out: &mut Vec<u8>) {
        enc(num << 3 | wire, out);
    }
    fn enc(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }
    fn bytes(num: u64, b: &[u8], out: &mut Vec<u8>) {
        key(num, 2, out);
        enc(b.len() as u64, out);
        out.extend_from_slice(b);
    }
    fn install(uid: &str, code: &str, path: &str) -> Vec<u8> {
        let mut settings = Vec::new();
        bytes(1, path.as_bytes(), &mut settings);
        bytes(2, b"US", &mut settings);
        let mut pi = Vec::new();
        bytes(1, uid.as_bytes(), &mut pi);
        bytes(2, code.as_bytes(), &mut pi);
        bytes(3, &settings, &mut pi);
        // A cached state submessage with a varint, as the real file has.
        let mut state = Vec::new();
        key(1, 0, &mut state);
        enc(1, &mut state);
        bytes(4, &state, &mut pi);
        pi
    }
    fn db(installs: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for i in installs {
            bytes(1, i, &mut out);
        }
        // An active-process field the reader ignores.
        let mut other = Vec::new();
        bytes(1, b"Battle.net.exe", &mut other);
        bytes(2, &other, &mut out);
        out
    }

    #[test]
    fn product_db_lists_each_install_with_its_code_and_path() {
        let buf = db(&[
            install("wow", "wow", "C:/Program Files (x86)/World of Warcraft"),
            install(
                "wow_classic",
                "wow_classic",
                "C:/Program Files (x86)/World of Warcraft",
            ),
            install("agent", "agent", "C:/ProgramData/Battle.net/Agent"),
            install("fenris", "fenris", "D:\\Games\\Diablo IV"),
        ]);
        assert_eq!(
            parse_product_db(&buf),
            vec![
                (
                    "wow".to_string(),
                    "C:/Program Files (x86)/World of Warcraft".to_string()
                ),
                (
                    "wow_classic".to_string(),
                    "C:/Program Files (x86)/World of Warcraft".to_string()
                ),
                (
                    "agent".to_string(),
                    "C:/ProgramData/Battle.net/Agent".to_string()
                ),
                ("fenris".to_string(), "D:\\Games\\Diablo IV".to_string()),
            ]
        );
    }

    #[test]
    fn a_file_that_isnt_a_product_db_gives_nothing() {
        assert!(parse_product_db(b"").is_empty());
        assert!(parse_product_db(b"{\"not\":\"protobuf\"}").is_empty());
        assert!(parse_product_db(&[0x0a, 0xff, 0xff, 0x01]).is_empty());
    }

    #[test]
    fn windows_paths_map_into_the_prefix() {
        let p = Path::new("/home/user/Games/battlenet");
        assert_eq!(
            wine_path(p, "C:\\Program Files (x86)\\World of Warcraft"),
            Some(PathBuf::from(
                "/home/user/Games/battlenet/drive_c/Program Files (x86)/World of Warcraft"
            ))
        );
        assert_eq!(
            wine_path(p, "D:/Games/WoW"),
            Some(PathBuf::from(
                "/home/user/Games/battlenet/dosdevices/d:/Games/WoW"
            ))
        );
        assert_eq!(wine_path(p, "relative/path"), None);
    }

    fn wow_install(root: &Path, flavors: &[(&str, &str)]) {
        put(
            &root.join(".build.info"),
            b"Branch!STRING:0|Product!STRING:0\nus|wow\n",
        );
        for (folder, exe) in flavors {
            put(&root.join(folder).join(exe), b"MZ");
        }
    }

    #[test]
    fn a_lutris_prefix_with_a_product_db_yields_wow_and_its_flavors() {
        let home = tmp("lutris");
        let prefix = home.join("Games").join("battlenet");
        let wow = prefix
            .join("drive_c")
            .join("Program Files (x86)")
            .join("World of Warcraft");
        wow_install(
            &wow,
            &[("_retail_", "Wow.exe"), ("_classic_era_", "WowClassic.exe")],
        );
        put(
            &prefix
                .join("drive_c")
                .join("ProgramData/Battle.net/Agent/product.db"),
            &db(&[
                install("wow", "wow", "C:/Program Files (x86)/World of Warcraft"),
                install(
                    "wow_classic_era",
                    "wow_classic_era",
                    "C:/Program Files (x86)/World of Warcraft",
                ),
                install("agent", "agent", "C:/ProgramData/Battle.net/Agent"),
            ]),
        );
        let prefixes = wine_prefixes(&home, &[]);
        assert_eq!(prefixes, vec![prefix.clone()]);
        let games = find_in_prefixes(&prefixes);
        let found: Vec<(String, &Path)> = games
            .iter()
            .map(|g| (g.name(), g.install.as_path()))
            .collect();
        // Retail and Classic Era share the folder: one game, two flavors.
        assert_eq!(
            found,
            vec![("World of Warcraft".to_string(), wow.as_path())]
        );
        assert!(games
            .iter()
            .all(|g| g.prefix.as_deref() == Some(prefix.as_path())));
        assert_eq!(
            wow_flavors(&wow),
            vec![WowFlavor::Retail, WowFlavor::ClassicEra]
        );
    }

    #[cfg(unix)]
    #[test]
    fn one_wow_folder_reached_from_several_prefixes_is_one_game() {
        let home = tmp("shared");
        let shared = home.join("Library/World of Warcraft");
        wow_install(&shared, &[("_retail_", "Wow.exe"), ("_ptr_", "WowT.exe")]);
        let mut prefixes = Vec::new();
        for name in ["battlenet", "battlenet-2", "lutris-wow"] {
            let prefix = home.join("Games").join(name);
            std::fs::create_dir_all(prefix.join("dosdevices")).unwrap();
            std::os::unix::fs::symlink(home.join("Library"), prefix.join("dosdevices/d:")).unwrap();
            put(
                &prefix
                    .join("drive_c")
                    .join("ProgramData/Battle.net/Agent/product.db"),
                &db(&[
                    install("wow", "wow", "D:/World of Warcraft"),
                    install("wow_ptr", "wow_ptr", "D:/World of Warcraft"),
                ]),
            );
            prefixes.push(prefix);
        }
        // A symlinked ~/Games reaching the same prefix a second way.
        std::os::unix::fs::symlink(home.join("Games"), home.join("GamesLink")).unwrap();
        prefixes.push(home.join("GamesLink/battlenet"));
        let games = find_in_prefixes(&prefixes);
        assert_eq!(games.len(), 1, "{games:?}");
        assert_eq!(games[0].product, "wow");
        assert_eq!(games[0].install, std::fs::canonicalize(&shared).unwrap());
        assert_eq!(
            wow_flavors(&games[0].install),
            vec![WowFlavor::Retail, WowFlavor::Ptr]
        );
    }

    #[test]
    fn a_proton_compatdata_prefix_with_no_db_is_found_by_its_default_folder() {
        let home = tmp("proton");
        let lib = home.join(".local/share/Steam");
        let prefix = lib.join("steamapps/compatdata/3141592653/pfx");
        let wow = prefix.join("drive_c/Program Files (x86)/World of Warcraft");
        put(&wow.join("_retail_/Interface/AddOns/.keep"), b"");
        let prefixes = wine_prefixes(&home, &[lib]);
        assert_eq!(prefixes, vec![prefix.clone()]);
        assert_eq!(
            find_in_prefixes(&prefixes),
            vec![BnetGame {
                product: "wow".into(),
                install: wow,
                prefix: Some(prefix),
            }]
        );
    }

    #[test]
    fn bottles_and_plain_wine_prefixes_are_scanned_and_empty_ones_give_nothing() {
        let home = tmp("bottles");
        let bottle = home.join(".local/share/bottles/bottles/Battle-net");
        put(&bottle.join("drive_c/.keep"), b"");
        put(&home.join(".wine/drive_c/.keep"), b"");
        // A folder under ~/Games that isn't a prefix.
        put(&home.join("Games/notes.txt"), b"");
        let prefixes = wine_prefixes(&home, &[]);
        assert_eq!(
            prefixes,
            vec![
                home.join(".local/share/bottles/bottles/Battle-net"),
                home.join(".wine")
            ]
        );
        assert!(find_in_prefixes(&prefixes).is_empty());
    }

    #[test]
    fn prefixes_named_in_lutris_and_heroic_configs_are_scanned() {
        let home = tmp("configs");
        let lutris_pfx = home.join("mnt/ssd/wine/bnet");
        let heroic_pfx = home.join("prefixes/heroic-bnet");
        put(&lutris_pfx.join("drive_c/.keep"), b"");
        put(&heroic_pfx.join("drive_c/.keep"), b"");
        put(
            &home.join(".config/lutris/games/battlenet-1700000000.yml"),
            format!(
                "game:\n  exe: Battle.net.exe\n  prefix: {}\nwine:\n  version: ge\n",
                lutris_pfx.display()
            )
            .as_bytes(),
        );
        put(
            &home.join(".config/heroic/GamesConfig/bnet.json"),
            format!(
                "{{\n  \"bnet\": {{\n    \"winePrefix\": \"{}\",\n  }}\n}}\n",
                heroic_pfx.display()
            )
            .as_bytes(),
        );
        // A prefix line that points at nothing real is skipped.
        put(
            &home.join(".config/lutris/games/gone.yml"),
            b"game:\n  prefix: /nowhere/at/all\n",
        );
        assert_eq!(wine_prefixes(&home, &[]), vec![lutris_pfx, heroic_pfx]);
    }

    #[test]
    fn windows_reads_the_agent_db_and_default_folders_on_the_system_drive() {
        let drive = tmp("windows");
        let wow = drive.join("Program Files (x86)").join("World of Warcraft");
        wow_install(&wow, &[("_retail_", "Wow.exe")]);
        let d4 = drive.join("Games").join("Diablo IV");
        std::fs::create_dir_all(&d4).unwrap();
        put(
            &drive.join("ProgramData/Battle.net/Agent/product.db"),
            &db(&[install("fenris", "fenris", &d4.to_string_lossy())]),
        );
        let names: Vec<String> = find_on_windows(&drive).iter().map(BnetGame::name).collect();
        assert_eq!(
            names,
            vec!["Diablo IV".to_string(), "World of Warcraft".to_string()]
        );
    }

    fn proc(comm: &str, cmdline: &str) -> (String, String) {
        (comm.into(), cmdline.into())
    }

    #[test]
    fn a_classic_exe_is_placed_by_the_folder_it_runs_from() {
        let proc = |comm: &str, cmd: &str| (comm.to_owned(), cmd.to_owned());
        let anniversary = proc(
            "WowClassic.exe",
            r"C:\Program Files (x86)\World of Warcraft\_anniversary_\WowClassic.exe -launch",
        );
        assert_eq!(wow_running(&[anniversary]), Some(WowFlavor::Anniversary));
        assert_eq!(
            wow_running(&[proc("WowClassic.exe", "")]),
            Some(WowFlavor::Classic)
        );
        assert_eq!(
            wow_running(&[proc("WowT.exe", "/games/wow/_xptr_/WowT.exe")]),
            Some(WowFlavor::Xptr)
        );

        let root = tmp("anniversary");
        for f in ["_classic_", "_anniversary_", "_classic_era_"] {
            std::fs::create_dir_all(root.join(f).join("Interface")).unwrap();
        }
        assert_eq!(
            wow_flavors(&root),
            vec![
                WowFlavor::Classic,
                WowFlavor::Anniversary,
                WowFlavor::ClassicEra
            ]
        );
        assert_eq!(
            running_flavor_dir(&root, WowFlavor::Anniversary),
            Some((WowFlavor::Anniversary, root.join("_anniversary_")))
        );
        // A bare Classic exe still lands on the first Classic folder there.
        assert_eq!(
            running_flavor_dir(&root, WowFlavor::Classic).map(|(f, _)| f),
            Some(WowFlavor::Classic)
        );
    }

    #[test]
    fn wow_is_seen_running_through_wine_by_name_or_first_argument() {
        assert_eq!(
            wow_running(&[proc("bash", "bash"), proc("Wow.exe", "")]),
            Some(WowFlavor::Retail)
        );
        assert_eq!(
            wow_running(&[proc(
                "wine64-preload",
                "C:\\Program Files (x86)\\World of Warcraft\\_classic_\\WowClassic.exe -launch"
            )]),
            Some(WowFlavor::Classic)
        );
        assert_eq!(
            wow_running(&[proc("Battle.net.exe", "Battle.net.exe")]),
            None
        );
        // A file that only mentions the exe isn't the game running.
        assert_eq!(wow_running(&[proc("vim", "vim /tmp/notwow.exe.txt")]), None);
        assert_eq!(
            wow_running(&[proc(
                "wine64-preload",
                "Z:\\home\\user\\Games\\wow\\_ptr_\\WowT.exe"
            )]),
            Some(WowFlavor::Ptr)
        );
        assert_eq!(wow_running(&[]), None);
    }

    #[test]
    fn blizzard_covers_name_public_art_for_every_listed_product() {
        for code in [
            "wow",
            "wow_classic",
            "wow_classic_era",
            "wow_classic_ptr",
            "wowt",
            "wowxptr",
            "wow_beta",
            "pro",
            "fenris",
            "osi",
            "d3",
            "anbs",
            "hs_beta",
            "heroes",
            "s1",
            "s2",
            "w3",
            "rtro",
            "wlby",
            "viper",
            "odin",
            "lazr",
            "zeus",
            "fore",
            "auks",
            "gryphon",
        ] {
            let tall = blizzard_cover_urls(code, true);
            let wide = blizzard_cover_urls(code, false);
            assert!(!tall.is_empty(), "{code} tall");
            assert!(!wide.is_empty(), "{code} wide");
            for url in tall.iter().chain(wide.iter()) {
                assert!(cover_host_ok(url), "{url}");
                assert!(url.starts_with("https://"), "{url}");
            }
        }
        assert_eq!(steam_app_id("fenris"), Some(2_344_520));
        assert_eq!(steam_app_id("pro"), Some(2_357_570));
        assert_eq!(steam_app_id("wow"), None);
        assert!(blizzard_cover_urls("wow", true)[0].contains("wow-thumbnail"));
        assert!(blizzard_cover_urls("wow_classic", true)[0].contains("wow-classic"));
        assert!(blizzard_cover_urls("wowt", true)[0].contains("wow-thumbnail"));
        assert!(blizzard_cover_urls("wowxptr", true)[0].contains("wow-thumbnail"));
        assert!(!cover_host_ok("https://evil.example/x.jpg"));
        assert!(!cover_host_ok("http://news.blizzard.com/x.jpg"));
        assert!(cover_host_ok(
            "https://cloudflare.steamstatic.com/steam/apps/620/header.jpg"
        ));
        assert!(!cover_host_ok(
            "https://me@x.steamstatic.com.evil.example/a.jpg"
        ));
    }

    #[test]
    fn a_classic_exe_maps_to_the_classic_folder_that_exists() {
        let root = tmp("flavor");
        wow_install(
            &root,
            &[("_classic_era_", "WowClassic.exe"), ("_retail_", "Wow.exe")],
        );
        assert_eq!(
            running_flavor_dir(&root, WowFlavor::Classic),
            Some((WowFlavor::ClassicEra, root.join("_classic_era_")))
        );
        assert_eq!(
            running_flavor_dir(&root, WowFlavor::Retail),
            Some((WowFlavor::Retail, root.join("_retail_")))
        );
        assert_eq!(running_flavor_dir(&root, WowFlavor::Ptr), None);
    }

    #[test]
    fn wow_forever_is_a_wow_product_with_its_own_flavor() {
        let root = tmp("forever");
        wow_install(&root, &[("_forever_", "Wow.exe")]);
        put(
            &root.join("ProgramData/Battle.net/Agent/product.db"),
            &db(&[install("wowf", "wowf", &root.to_string_lossy())]),
        );
        let games = find_on_windows(&root);
        assert_eq!(games.len(), 1);
        assert!(games[0].is_wow());
        assert_eq!(games[0].name(), "World of Warcraft: Forever");
        assert!(blizzard_cover_urls("wowf", true)[0].contains("wow-thumbnail"));
        assert_eq!(wow_flavors(&root), vec![WowFlavor::Forever]);

        let running = wow_running(&[proc(
            "Wow.exe",
            r"C:\Program Files (x86)\World of Warcraft\_forever_\Wow.exe -launch",
        )]);
        assert_eq!(running, Some(WowFlavor::Forever));
        // A bare process name still finds the only folder that runs it.
        assert_eq!(
            running_flavor_dir(&root, WowFlavor::Retail),
            Some((WowFlavor::Forever, root.join("_forever_")))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hearthstone_and_heroes_answer_to_their_product_codes() {
        assert_eq!(product_name("hsb"), Some("Hearthstone"));
        assert_eq!(product_name("hero"), Some("Heroes of the Storm"));
        assert!(blizzard_cover_urls("hsb", true)[0].ends_with("/Showcase.jpg"));
        assert!(blizzard_cover_urls("hero", true)[0].ends_with("/og_image.webp"));
        assert_eq!(blizzard_cover_urls("hsb", false), HS_WIDE);
        assert_eq!(blizzard_cover_urls("hero", false), HEROES_WIDE);
    }

    #[test]
    fn macos_reads_the_shared_agent_db() {
        let root = tmp("mac");
        let hs = root.join("Applications").join("Hearthstone");
        std::fs::create_dir_all(&hs).unwrap();
        let wow = root.join("Volumes").join("Games").join("WoW");
        wow_install(&wow, &[]);
        put(
            &root.join("Users/Shared/Battle.net/Agent/product.db"),
            &db(&[
                install("agent", "agent", "/Users/Shared/Battle.net/Agent"),
                install("hs_beta", "hsb", "/Applications/Hearthstone"),
                install("wow_classic", "wow_classic", "/Volumes/Games/WoW/"),
                install("s2", "s2", "/Applications/StarCraft II"),
            ]),
        );
        let game = |product: &str, install: PathBuf| BnetGame {
            product: product.into(),
            install,
            prefix: None,
        };
        assert_eq!(
            find_on_macos(&root),
            vec![game("hsb", hs), game("wow_classic", wow)]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn macos_without_a_db_finds_wow_in_applications() {
        let root = tmp("mac-default");
        assert_eq!(find_on_macos(&root), vec![]);
        let wow = root.join("Applications").join("World of Warcraft");
        std::fs::create_dir_all(wow.join("_retail_").join("World of Warcraft.app")).unwrap();
        std::fs::create_dir_all(wow.join("_classic_").join("World of Warcraft Launcher.app"))
            .unwrap();
        assert_eq!(
            find_on_macos(&root),
            vec![BnetGame {
                product: "wow".into(),
                install: wow.clone(),
                prefix: None,
            }]
        );
        assert_eq!(wow_flavors(&wow), vec![WowFlavor::Retail]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
