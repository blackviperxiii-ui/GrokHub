//! The free starter list Pulse follows when it knows nothing yet, and what the
//! interests box and the setup page add to it. Every entry is a free public
//! feed (RSS, Atom, a subreddit, a GitHub releases feed or a YouTube channel
//! feed); nothing here needs a key or a paid API.
//!
//! A [`Pack`] is one area (gaming, science, local news, ...): the words that
//! name it and the sources that cover it. The first source of a pack is its
//! lead, the one kept for variety when a person's interests point elsewhere.

use crate::pulse_sources::SourceKind;

/// One area of the generic starter list.
pub struct Pack {
    pub id: &'static str,
    /// Shown when a source is explained, e.g. "Gaming".
    pub label: &'static str,
    /// Whole words or phrases that name this area, lowercase.
    pub keywords: &'static [&'static str],
    pub sources: &'static [(SourceKind, &'static str)],
}

pub const PACKS: &[Pack] = &[
    Pack {
        id: "tech",
        label: "Tech",
        keywords: &[
            "tech",
            "technology",
            "gadgets",
            "gadget",
            "apple",
            "google",
            "microsoft",
            "software",
            "startups",
            "electronics",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.theverge.com/rss/index.xml"),
            (
                SourceKind::Rss,
                "https://feeds.arstechnica.com/arstechnica/index",
            ),
            (SourceKind::Rss, "https://www.wired.com/feed/rss"),
            (SourceKind::Rss, "https://techcrunch.com/feed/"),
            (SourceKind::Rss, "https://www.engadget.com/rss.xml"),
            (SourceKind::Rss, "https://www.techradar.com/rss"),
            (SourceKind::Rss, "https://www.zdnet.com/news/rss.xml"),
            (SourceKind::Rss, "https://www.cnet.com/rss/news/"),
            (SourceKind::Rss, "https://9to5mac.com/feed/"),
            (SourceKind::Rss, "https://9to5google.com/feed/"),
            (SourceKind::Rss, "https://www.androidauthority.com/feed/"),
            (
                SourceKind::Rss,
                "https://www.theregister.com/headlines.atom",
            ),
            (SourceKind::Rss, "https://www.gizmodo.com/feed"),
            (SourceKind::Rss, "https://www.slashgear.com/feed/"),
            (SourceKind::Rss, "https://news.ycombinator.com/rss"),
            (SourceKind::Reddit, "technology"),
            (SourceKind::Reddit, "gadgets"),
            (SourceKind::YouTube, "UCBJycsmduvYEL83R_U4JriQ"),
            (SourceKind::YouTube, "UCXuqSBlHAE6Xw-yeJA0Tunw"),
        ],
    },
    Pack {
        id: "ai",
        label: "AI",
        keywords: &[
            "ai",
            "llm",
            "llms",
            "machine learning",
            "openai",
            "chatgpt",
            "claude",
            "gemini",
            "grok",
            "neural",
            "generative",
            "local models",
            "deep learning",
        ],
        sources: &[
            (SourceKind::Rss, "https://openai.com/news/rss.xml"),
            (SourceKind::Rss, "https://huggingface.co/blog/feed.xml"),
            (SourceKind::Rss, "https://blog.google/technology/ai/rss/"),
            (SourceKind::Rss, "https://www.technologyreview.com/feed/"),
            (SourceKind::Rss, "https://the-decoder.com/feed/"),
            (SourceKind::Rss, "https://blogs.nvidia.com/feed/"),
            (
                SourceKind::Rss,
                "https://simonwillison.net/atom/everything/",
            ),
            (SourceKind::Rss, "https://deepmind.google/blog/rss.xml"),
            (SourceKind::Rss, "https://machinelearning.apple.com/rss.xml"),
            (SourceKind::Rss, "https://www.marktechpost.com/feed/"),
            (SourceKind::Reddit, "LocalLLaMA"),
            (SourceKind::Reddit, "MachineLearning"),
            (SourceKind::Reddit, "artificial"),
            (SourceKind::GithubReleases, "ollama/ollama"),
            (SourceKind::GithubReleases, "ggml-org/llama.cpp"),
            (SourceKind::YouTube, "UCbfYPyITQ-7l4upoX8nvctg"),
        ],
    },
    Pack {
        id: "gaming",
        label: "Gaming",
        keywords: &[
            "gaming",
            "games",
            "game",
            "videogames",
            "pc gaming",
            "steam",
            "xbox",
            "playstation",
            "nintendo",
            "esports",
            "gamer",
            "rpg",
            "fps",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.pcgamer.com/rss/"),
            (SourceKind::Rss, "https://www.rockpapershotgun.com/feed"),
            (SourceKind::Rss, "https://www.gamespot.com/feeds/news/"),
            (SourceKind::Rss, "https://feeds.feedburner.com/ign/all"),
            (SourceKind::Rss, "https://www.eurogamer.net/feed"),
            (SourceKind::Rss, "https://kotaku.com/rss"),
            (SourceKind::Rss, "https://www.polygon.com/rss/index.xml"),
            (SourceKind::Rss, "https://www.gamesindustry.biz/feed"),
            (SourceKind::Rss, "https://www.vg247.com/feed"),
            (SourceKind::Rss, "https://www.gematsu.com/feed"),
            (SourceKind::Rss, "https://www.nintendolife.com/feeds/latest"),
            (SourceKind::Rss, "https://www.pushsquare.com/feeds/latest"),
            (
                SourceKind::Rss,
                "https://www.gamingonlinux.com/article_rss.php",
            ),
            (
                SourceKind::Rss,
                "https://store.steampowered.com/feeds/news.xml",
            ),
            (SourceKind::Reddit, "gaming"),
            (SourceKind::Reddit, "pcgaming"),
            (SourceKind::Reddit, "Games"),
            (SourceKind::Reddit, "Steam"),
            (SourceKind::YouTube, "UC9PBzalIcEQCsiIkq36PyUA"),
        ],
    },
    Pack {
        id: "pchardware",
        label: "PC hardware",
        keywords: &[
            "pc hardware",
            "hardware",
            "gpu",
            "cpu",
            "graphics card",
            "pc building",
            "build a pc",
            "motherboard",
            "nvidia",
            "amd",
            "intel",
            "overclocking",
            "ssd",
            "homelab",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.tomshardware.com/feeds/all"),
            (SourceKind::Rss, "https://www.techpowerup.com/rss/news"),
            (SourceKind::Rss, "https://www.pcworld.com/feed"),
            (SourceKind::Rss, "https://wccftech.com/feed/"),
            (SourceKind::Rss, "https://www.phoronix.com/rss.php"),
            (SourceKind::Rss, "https://www.servethehome.com/feed/"),
            (SourceKind::Rss, "https://hothardware.com/rss/news"),
            (SourceKind::Reddit, "buildapc"),
            (SourceKind::Reddit, "hardware"),
            (SourceKind::Reddit, "nvidia"),
            (SourceKind::Reddit, "Amd"),
            (SourceKind::YouTube, "UChIs72whgZI9w6d6FhwGGHA"),
        ],
    },
    Pack {
        id: "science",
        label: "Science",
        keywords: &[
            "science",
            "physics",
            "biology",
            "chemistry",
            "research",
            "scientific",
            "math",
            "mathematics",
            "neuroscience",
            "astronomy",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.sciencedaily.com/rss/all.xml"),
            (SourceKind::Rss, "https://phys.org/rss-feed/"),
            (SourceKind::Rss, "https://www.quantamagazine.org/feed/"),
            (SourceKind::Rss, "https://www.nature.com/nature.rss"),
            (SourceKind::Rss, "https://www.sciencenews.org/feed"),
            (SourceKind::Rss, "https://www.livescience.com/feeds/all"),
            (
                SourceKind::Rss,
                "https://feeds.arstechnica.com/arstechnica/science",
            ),
            (SourceKind::Reddit, "science"),
            (SourceKind::Reddit, "Futurology"),
            (SourceKind::Reddit, "askscience"),
            (SourceKind::YouTube, "UCHnyfMqiRRG1u-2MsSQLbXA"),
            (SourceKind::YouTube, "UCsXVk37bltHxD1rDPwtNM8Q"),
        ],
    },
    Pack {
        id: "space",
        label: "Space",
        keywords: &[
            "space",
            "nasa",
            "spacex",
            "rocket",
            "rockets",
            "astronomy",
            "telescope",
            "mars",
            "moon",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.nasa.gov/feed/"),
            (SourceKind::Rss, "https://www.space.com/feeds/all"),
            (SourceKind::Rss, "https://spacenews.com/feed/"),
            (SourceKind::Rss, "https://www.universetoday.com/feed/"),
            (SourceKind::Rss, "https://earthsky.org/feed/"),
            (SourceKind::Rss, "https://www.planetary.org/rss/articles"),
            (SourceKind::Reddit, "space"),
            (SourceKind::Reddit, "spacex"),
            (SourceKind::YouTube, "UCLA_DiR1FfKNvjuUpBHmylQ"),
        ],
    },
    Pack {
        id: "world",
        label: "World news",
        keywords: &[
            "world news",
            "politics",
            "current events",
            "geopolitics",
            "international",
        ],
        sources: &[
            (
                SourceKind::Rss,
                "https://feeds.bbci.co.uk/news/world/rss.xml",
            ),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/World.xml",
            ),
            (SourceKind::Rss, "https://www.aljazeera.com/xml/rss/all.xml"),
            (SourceKind::Rss, "https://feeds.npr.org/1004/rss.xml"),
            (SourceKind::Rss, "https://www.france24.com/en/rss"),
            (SourceKind::Rss, "https://rss.dw.com/rdf/rss-en-all"),
            (
                SourceKind::Rss,
                "https://feeds.washingtonpost.com/rss/world",
            ),
            (SourceKind::Rss, "https://www.cbsnews.com/latest/rss/world"),
            (
                SourceKind::Rss,
                "https://abcnews.go.com/abcnews/internationalheadlines",
            ),
            (SourceKind::Reddit, "worldnews"),
            (SourceKind::Reddit, "news"),
        ],
    },
    Pack {
        id: "business",
        label: "Business",
        keywords: &[
            "business",
            "economy",
            "markets",
            "stocks",
            "startups",
            "entrepreneur",
            "entrepreneurship",
            "finance",
            "investing",
        ],
        sources: &[
            (
                SourceKind::Rss,
                "https://feeds.bbci.co.uk/news/business/rss.xml",
            ),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/Business.xml",
            ),
            (SourceKind::Rss, "https://feeds.npr.org/1006/rss.xml"),
            (SourceKind::Rss, "https://fortune.com/feed/"),
            (
                SourceKind::Rss,
                "https://feeds.a.dj.com/rss/RSSMarketsMain.xml",
            ),
            (SourceKind::Rss, "https://www.entrepreneur.com/latest.rss"),
            (SourceKind::Rss, "https://www.forbes.com/business/feed/"),
            (SourceKind::Rss, "https://www.businessinsider.com/rss"),
            (SourceKind::Reddit, "business"),
            (SourceKind::Reddit, "startups"),
        ],
    },
    Pack {
        id: "sports",
        label: "Sports",
        keywords: &[
            "sports",
            "sport",
            "football",
            "soccer",
            "basketball",
            "nba",
            "nfl",
            "baseball",
            "mlb",
            "hockey",
            "nhl",
            "tennis",
            "golf",
            "f1",
            "formula 1",
            "cricket",
            "rugby",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.espn.com/espn/rss/news"),
            (SourceKind::Rss, "https://feeds.bbci.co.uk/sport/rss.xml"),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/Sports.xml",
            ),
            (SourceKind::Rss, "https://www.cbssports.com/rss/headlines/"),
            (SourceKind::Rss, "https://sports.yahoo.com/rss/"),
            (SourceKind::Rss, "https://feeds.npr.org/1055/rss.xml"),
            (SourceKind::Rss, "https://www.skysports.com/rss/12040"),
            (SourceKind::Reddit, "sports"),
            (SourceKind::Reddit, "nba"),
            (SourceKind::Reddit, "soccer"),
            (SourceKind::Reddit, "nfl"),
        ],
    },
    Pack {
        id: "entertainment",
        label: "Entertainment",
        keywords: &[
            "entertainment",
            "movies",
            "movie",
            "film",
            "films",
            "tv",
            "television",
            "streaming",
            "celebrity",
            "netflix",
            "shows",
        ],
        sources: &[
            (SourceKind::Rss, "https://variety.com/feed/"),
            (SourceKind::Rss, "https://www.hollywoodreporter.com/feed/"),
            (SourceKind::Rss, "https://deadline.com/feed/"),
            (SourceKind::Rss, "https://www.rollingstone.com/feed/"),
            (
                SourceKind::Rss,
                "https://feeds.bbci.co.uk/news/entertainment_and_arts/rss.xml",
            ),
            (SourceKind::Rss, "https://www.avclub.com/rss"),
            (SourceKind::Rss, "https://screenrant.com/feed/"),
            (SourceKind::Rss, "https://www.indiewire.com/feed/"),
            (SourceKind::Reddit, "movies"),
            (SourceKind::Reddit, "television"),
        ],
    },
    Pack {
        id: "local",
        label: "Local and national news",
        keywords: &["local news", "neighborhood", "city news"],
        sources: &[
            (
                SourceKind::Rss,
                "https://abcnews.go.com/abcnews/usheadlines",
            ),
            (
                SourceKind::Rss,
                "https://feeds.bbci.co.uk/news/england/rss.xml",
            ),
            (SourceKind::Rss, "https://www.latimes.com/local/rss2.0.xml"),
            (SourceKind::Rss, "https://feeds.npr.org/1003/rss.xml"),
            (SourceKind::Rss, "https://www.cbsnews.com/latest/rss/main"),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/US.xml",
            ),
            (SourceKind::Rss, "https://feeds.npr.org/1001/rss.xml"),
            (SourceKind::Rss, "https://www.cbc.ca/webfeed/rss/rss-canada"),
            (
                SourceKind::Rss,
                "https://www.abc.net.au/news/feed/51120/rss.xml",
            ),
            (SourceKind::Reddit, "UpliftingNews"),
        ],
    },
    Pack {
        id: "howto",
        label: "How-to and DIY",
        keywords: &[
            "diy",
            "how to",
            "how-to",
            "home improvement",
            "woodworking",
            "crafts",
            "maker",
            "makers",
            "repair",
            "life hacks",
            "tutorials",
            "3d printing",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.howtogeek.com/feed/"),
            (SourceKind::Rss, "https://lifehacker.com/rss"),
            (SourceKind::Rss, "https://makezine.com/feed/"),
            (SourceKind::Rss, "https://hackaday.com/blog/feed/"),
            (SourceKind::Rss, "https://www.familyhandyman.com/feed/"),
            (
                SourceKind::Rss,
                "https://www.popularmechanics.com/rss/all.xml/",
            ),
            (SourceKind::Rss, "https://www.diyphotography.net/feed/"),
            (SourceKind::Rss, "https://www.wikihow.com/feed.rss"),
            (SourceKind::Reddit, "DIY"),
            (SourceKind::Reddit, "LifeProTips"),
            (SourceKind::Reddit, "HomeImprovement"),
            (SourceKind::Reddit, "todayilearned"),
        ],
    },
    Pack {
        id: "programming",
        label: "Programming",
        keywords: &[
            "programming",
            "coding",
            "software engineering",
            "developer",
            "developers",
            "rust",
            "python",
            "javascript",
            "typescript",
            "golang",
            "web development",
            "webdev",
            "open source",
            "github",
            "react",
            "tauri",
        ],
        sources: &[
            (SourceKind::Rss, "https://github.blog/feed/"),
            (SourceKind::Rss, "https://blog.rust-lang.org/feed.xml"),
            (SourceKind::Rss, "https://stackoverflow.blog/feed/"),
            (SourceKind::Rss, "https://www.infoq.com/feed/"),
            (SourceKind::Rss, "https://blog.jetbrains.com/feed/"),
            (SourceKind::Rss, "https://css-tricks.com/feed/"),
            (SourceKind::Rss, "https://www.smashingmagazine.com/feed/"),
            (SourceKind::Rss, "https://martinfowler.com/feed.atom"),
            (SourceKind::Rss, "https://dev.to/feed"),
            (
                SourceKind::Rss,
                "https://devblogs.microsoft.com/dotnet/feed/",
            ),
            (SourceKind::Rss, "https://blog.golang.org/feed.atom"),
            (SourceKind::Rss, "https://go.dev/blog/feed.atom"),
            (SourceKind::Rss, "https://lwn.net/headlines/rss"),
            (SourceKind::Reddit, "programming"),
            (SourceKind::Reddit, "rust"),
            (SourceKind::Reddit, "webdev"),
            (SourceKind::GithubReleases, "rust-lang/rust"),
            (SourceKind::GithubReleases, "microsoft/vscode"),
            (SourceKind::GithubReleases, "python/cpython"),
            (SourceKind::GithubReleases, "nodejs/node"),
            (SourceKind::GithubReleases, "golang/go"),
            (SourceKind::GithubReleases, "tauri-apps/tauri"),
            (SourceKind::GithubReleases, "facebook/react"),
            (SourceKind::YouTube, "UCsBjURrPoezykLs9EqgamOA"),
        ],
    },
    Pack {
        id: "linux",
        label: "Linux and open source",
        keywords: &[
            "linux",
            "ubuntu",
            "open source",
            "self hosted",
            "selfhosted",
            "debian",
            "arch linux",
            "fedora",
            "foss",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.omgubuntu.co.uk/feed"),
            (SourceKind::Rss, "https://9to5linux.com/feed"),
            (
                SourceKind::Rss,
                "https://www.linuxuprising.com/feeds/posts/default",
            ),
            (SourceKind::Reddit, "linux"),
            (SourceKind::Reddit, "opensource"),
            (SourceKind::Reddit, "selfhosted"),
        ],
    },
    Pack {
        id: "security",
        label: "Security",
        keywords: &[
            "security",
            "cybersecurity",
            "infosec",
            "privacy",
            "hacking",
            "malware",
            "vulnerabilities",
            "cve",
        ],
        sources: &[
            (SourceKind::Rss, "https://krebsonsecurity.com/feed/"),
            (SourceKind::Rss, "https://www.bleepingcomputer.com/feed/"),
            (
                SourceKind::Rss,
                "https://feeds.feedburner.com/TheHackersNews",
            ),
            (SourceKind::Rss, "https://www.schneier.com/feed/atom/"),
            (SourceKind::Rss, "https://www.darkreading.com/rss.xml"),
            (
                SourceKind::Rss,
                "https://thehackernews.com/feeds/posts/default",
            ),
            (SourceKind::Rss, "https://www.troyhunt.com/rss/"),
            (SourceKind::Reddit, "netsec"),
            (SourceKind::Reddit, "cybersecurity"),
        ],
    },
    Pack {
        id: "health",
        label: "Health and fitness",
        keywords: &[
            "health",
            "fitness",
            "wellness",
            "nutrition",
            "medicine",
            "medical",
            "sleep",
            "mental health",
            "exercise",
            "workout",
        ],
        sources: &[
            (
                SourceKind::Rss,
                "https://www.sciencedaily.com/rss/health_medicine.xml",
            ),
            (SourceKind::Rss, "https://feeds.npr.org/1128/rss.xml"),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/Health.xml",
            ),
            (
                SourceKind::Rss,
                "https://feeds.bbci.co.uk/news/health/rss.xml",
            ),
            (SourceKind::Reddit, "health"),
            (SourceKind::Reddit, "fitness"),
        ],
    },
    Pack {
        id: "food",
        label: "Food and cooking",
        keywords: &[
            "food",
            "cooking",
            "recipes",
            "recipe",
            "baking",
            "cuisine",
            "restaurants",
            "kitchen",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.bonappetit.com/feed/rss"),
            (SourceKind::Rss, "https://www.eater.com/rss/index.xml"),
            (SourceKind::Rss, "https://minimalistbaker.com/feed/"),
            (SourceKind::Reddit, "food"),
            (SourceKind::Reddit, "Cooking"),
            (SourceKind::Reddit, "recipes"),
        ],
    },
    Pack {
        id: "travel",
        label: "Travel",
        keywords: &[
            "travel",
            "trips",
            "vacation",
            "hiking",
            "destinations",
            "flights",
            "tourism",
            "camping",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.cntraveler.com/feed/rss"),
            (SourceKind::Rss, "https://www.nomadicmatt.com/feed/"),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/Travel.xml",
            ),
            (SourceKind::Reddit, "travel"),
            (SourceKind::Reddit, "solotravel"),
        ],
    },
    Pack {
        id: "cars",
        label: "Cars",
        keywords: &[
            "cars",
            "car",
            "automotive",
            "electric vehicles",
            "ev",
            "evs",
            "tesla",
            "motorcycles",
            "driving",
            "racing",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.motor1.com/rss/articles/all/"),
            (SourceKind::Rss, "https://www.caranddriver.com/rss/all.xml/"),
            (SourceKind::Rss, "https://electrek.co/feed/"),
            (SourceKind::Rss, "https://www.autocar.co.uk/rss"),
            (SourceKind::Reddit, "cars"),
            (SourceKind::Reddit, "electricvehicles"),
        ],
    },
    Pack {
        id: "music",
        label: "Music",
        keywords: &[
            "music", "albums", "concerts", "guitar", "piano", "bands", "songs", "hip hop",
        ],
        sources: &[
            (SourceKind::Rss, "https://pitchfork.com/feed/feed-news/rss"),
            (SourceKind::Rss, "https://www.billboard.com/feed/"),
            (SourceKind::Rss, "https://consequence.net/feed/"),
            (SourceKind::Rss, "https://www.nme.com/feed"),
            (SourceKind::Rss, "https://www.stereogum.com/feed/"),
            (SourceKind::Reddit, "Music"),
            (SourceKind::Reddit, "listentothis"),
        ],
    },
    Pack {
        id: "books",
        label: "Books",
        keywords: &[
            "books",
            "reading",
            "novels",
            "fiction",
            "literature",
            "sci-fi",
            "fantasy",
            "authors",
            "book",
        ],
        sources: &[
            (SourceKind::Rss, "https://lithub.com/feed/"),
            (SourceKind::Rss, "https://www.tor.com/feed/"),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/Books.xml",
            ),
            (SourceKind::Reddit, "books"),
            (SourceKind::Reddit, "printSF"),
        ],
    },
    Pack {
        id: "finance",
        label: "Personal finance",
        keywords: &[
            "personal finance",
            "budgeting",
            "saving",
            "retirement",
            "investing",
            "taxes",
            "crypto",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.nerdwallet.com/blog/feed/"),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/YourMoney.xml",
            ),
            (SourceKind::Rss, "https://www.kiplinger.com/feed/all"),
            (SourceKind::Reddit, "personalfinance"),
            (SourceKind::Reddit, "investing"),
        ],
    },
    Pack {
        id: "climate",
        label: "Climate and energy",
        keywords: &[
            "climate",
            "environment",
            "energy",
            "renewable",
            "solar",
            "sustainability",
            "weather",
            "green energy",
        ],
        sources: &[
            (SourceKind::Rss, "https://grist.org/feed/"),
            (SourceKind::Rss, "https://e360.yale.edu/feed.xml"),
            (SourceKind::Rss, "https://www.carbonbrief.org/feed/"),
            (
                SourceKind::Rss,
                "https://feeds.bbci.co.uk/news/science_and_environment/rss.xml",
            ),
            (
                SourceKind::Rss,
                "https://rss.nytimes.com/services/xml/rss/nyt/Climate.xml",
            ),
            (SourceKind::Reddit, "environment"),
            (SourceKind::Reddit, "energy"),
        ],
    },
    Pack {
        id: "photo",
        label: "Photography",
        keywords: &[
            "photography",
            "photos",
            "camera",
            "cameras",
            "lenses",
            "photo",
        ],
        sources: &[
            (SourceKind::Rss, "https://petapixel.com/feed/"),
            (SourceKind::Rss, "https://www.dpreview.com/feeds/news.xml"),
            (SourceKind::Rss, "https://fstoppers.com/rss.xml"),
            (SourceKind::Reddit, "photography"),
            (SourceKind::Reddit, "itookapicture"),
        ],
    },
    Pack {
        id: "design",
        label: "Design",
        keywords: &[
            "design",
            "ux",
            "ui",
            "typography",
            "graphic design",
            "web design",
            "product design",
            "architecture",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.designboom.com/feed/"),
            (SourceKind::Rss, "https://www.creativebloq.com/feeds/all"),
            (SourceKind::Rss, "https://alistapart.com/main/feed/"),
            (SourceKind::Rss, "https://uxdesign.cc/feed"),
            (SourceKind::Reddit, "web_design"),
            (SourceKind::Reddit, "Design"),
        ],
    },
    Pack {
        id: "mobile",
        label: "Phones",
        keywords: &[
            "mobile",
            "phone",
            "phones",
            "smartphone",
            "smartphones",
            "android",
            "iphone",
            "ios",
            "pixel",
            "galaxy",
        ],
        sources: &[
            (SourceKind::Rss, "https://www.androidpolice.com/feed/"),
            (
                SourceKind::Rss,
                "https://www.gsmarena.com/rss-news-reviews.php3",
            ),
            (SourceKind::Rss, "https://www.macrumors.com/macrumors.xml"),
            (SourceKind::Rss, "https://www.imore.com/feed"),
            (SourceKind::Rss, "https://www.phonearena.com/feed/news"),
            (SourceKind::Reddit, "android"),
            (SourceKind::Reddit, "apple"),
        ],
    },
    Pack {
        id: "homelab",
        label: "Smart home and homelab",
        keywords: &[
            "smart home",
            "home automation",
            "home assistant",
            "iot",
            "homelab",
            "self hosting",
            "raspberry pi",
        ],
        sources: &[
            (
                SourceKind::Rss,
                "https://www.theverge.com/rss/smart-home/index.xml",
            ),
            (SourceKind::Rss, "https://www.home-assistant.io/atom.xml"),
            (SourceKind::Rss, "https://www.makeuseof.com/feed/"),
            (SourceKind::Reddit, "homeautomation"),
            (SourceKind::Reddit, "homelab"),
            (SourceKind::GithubReleases, "home-assistant/core"),
        ],
    },
    Pack {
        id: "anime",
        label: "Anime and manga",
        keywords: &["anime", "manga", "otaku", "cosplay", "light novels"],
        sources: &[
            (
                SourceKind::Rss,
                "https://www.animenewsnetwork.com/all/rss.xml",
            ),
            (SourceKind::Rss, "https://myanimelist.net/rss/news.xml"),
            (SourceKind::Reddit, "anime"),
            (SourceKind::Reddit, "manga"),
        ],
    },
];

/// The pack with this id.
pub fn pack(id: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| p.id == id)
}

/// Best pack named by `text`: exact id or label, then the longest keyword,
/// then how many keywords hit. Pack order is only a last tie-break.
pub fn best_pack_named_in(text: &str) -> Option<&'static Pack> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut best: Option<(&'static Pack, u32)> = None;
    for pack in PACKS {
        let mut score = 0u32;
        if crate::interests::names_topic(text, pack.id) {
            score += 1_000;
        }
        if crate::interests::names_topic(text, pack.label) {
            score += 500;
        }
        for key in pack.keywords {
            if crate::interests::names_topic(text, key) {
                score += 10 + u32::try_from(key.len()).unwrap_or(0);
            }
        }
        if score == 0 {
            continue;
        }
        if best.is_none_or(|(_, have)| score > have) {
            best = Some((pack, score));
        }
    }
    best.map(|(pack, _)| pack)
}

/// The first pack that lists this source. A source two areas share belongs to
/// the first, so it is added and dropped once.
pub fn pack_of(kind: SourceKind, entry: &str) -> Option<&'static Pack> {
    PACKS.iter().find(|p| {
        p.sources
            .iter()
            .any(|(k, e)| *k == kind && e.eq_ignore_ascii_case(entry))
    })
}

impl Pack {
    /// The source that stays when everything else about the area is thinned out.
    pub fn lead(&self) -> Option<(SourceKind, &'static str)> {
        self.sources.first().copied()
    }

    /// True when `text` names this area: its label or one of its keywords, as whole words.
    pub fn named_in(&self, text: &str) -> bool {
        let named = |word: &str| crate::interests::names_topic(text, word);
        named(self.label) || self.keywords.iter().any(|k| named(k))
    }
}

/// Every source of every pack once, in pack order.
pub fn all_sources() -> Vec<(&'static Pack, SourceKind, &'static str)> {
    let mut out: Vec<(&'static Pack, SourceKind, &'static str)> = Vec::new();
    for pack in PACKS {
        for (kind, entry) in pack.sources {
            let dup = out
                .iter()
                .any(|(_, k, e)| k == kind && e.eq_ignore_ascii_case(entry));
            if !dup {
                out.push((pack, *kind, entry));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulse_sources::canonical_entry;

    #[test]
    fn the_generic_list_is_large_and_covers_the_areas_the_card_names() {
        let sources = all_sources();
        assert!(sources.len() >= 200, "{} sources", sources.len());
        for id in [
            "tech",
            "ai",
            "gaming",
            "pchardware",
            "science",
            "world",
            "business",
            "sports",
            "entertainment",
            "local",
            "howto",
        ] {
            let pack = pack(id).unwrap_or_else(|| panic!("no {id} pack"));
            assert!(pack.sources.len() >= 8, "{id} has {}", pack.sources.len());
        }
    }

    #[test]
    fn every_entry_is_already_in_its_canonical_form() {
        for (pack, kind, entry) in all_sources() {
            assert_eq!(
                canonical_entry(kind, entry).as_deref(),
                Ok(entry),
                "{} {entry}",
                pack.id
            );
        }
    }

    #[test]
    fn best_pack_named_in_prefers_programming_over_tech() {
        let pack = best_pack_named_in("software engineering rust").expect("pack");
        assert_eq!(pack.id, "programming");
        let tech = best_pack_named_in("gadgets").expect("tech");
        assert_eq!(tech.id, "tech");
        let business = best_pack_named_in("startup investing").expect("business");
        assert_eq!(business.id, "business");
    }

    #[test]
    fn feeds_are_https_and_no_source_repeats() {
        let listed: usize = PACKS.iter().map(|p| p.sources.len()).sum();
        let all = all_sources();
        assert_eq!(all.len(), listed, "a source is listed in two packs");
        for (_, kind, entry) in &all {
            if *kind == SourceKind::Rss {
                assert!(entry.starts_with("https://"), "{entry}");
            }
        }
    }

    #[test]
    fn pack_ids_are_unique_and_lowercase() {
        for (i, p) in PACKS.iter().enumerate() {
            assert_eq!(p.id, p.id.to_lowercase());
            assert!(PACKS.iter().skip(i + 1).all(|o| o.id != p.id), "{}", p.id);
            assert!(p.lead().is_some(), "{}", p.id);
        }
    }

    #[test]
    fn a_pack_is_named_by_whole_words_only() {
        let gaming = pack("gaming").unwrap();
        assert!(gaming.named_in("PC gaming and hiking"));
        assert!(gaming.named_in("Steam Deck"));
        assert!(!gaming.named_in("Gamelan music"));
        let ai = pack("ai").unwrap();
        assert!(ai.named_in("local LLM tools"));
        assert!(!ai.named_in("mountain trail"));
    }

    #[test]
    fn pack_of_finds_the_first_owner() {
        assert_eq!(
            pack_of(SourceKind::Reddit, "BUILDAPC").map(|p| p.id),
            Some("pchardware")
        );
        assert_eq!(
            pack_of(SourceKind::Rss, "https://www.phoronix.com/rss.php").map(|p| p.id),
            Some("pchardware")
        );
        assert!(pack_of(SourceKind::Rss, "https://example.com/feed").is_none());
    }
}
