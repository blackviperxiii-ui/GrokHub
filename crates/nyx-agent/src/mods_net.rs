//! The only HTTP the mod sources use, for both shells. Each request must be
//! https, to one of its source's own hosts, to a public address, and pass the
//! egress guard (which refuses everything while Offline only is on). A
//! redirect is followed only to another host of the same source, at most
//! three times ([`nyx_core::mods::fetch`] decides where a request may go).
//! Bodies are read up to a cap.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nyx_core::mods::fetch::{self, cap_for, DOWNLOAD_CAP, IMAGE_CAP, KEPT, LIST_CAP};
use nyx_core::mods::{Fetch, Keys, Reply, Request, Source, SourceError};

use crate::harness as hx;

/// The typed text a mod request sends, or `None` for a plain read. A recalled
/// memory line in a search is logged as personal.
fn sent_text(req: &Request, url: &str) -> Option<String> {
    req.carries_text.then(|| match &req.body {
        Some(body) => format!("{url}\n{body}"),
        None => url.to_string(),
    })
}

fn guard(config_dir: &Path, url: &str, text: Option<&str>) -> Result<(), SourceError> {
    nyx_core::offline::refuse().map_err(|_| SourceError::Offline)?;
    match text {
        Some(text) => hx::guard_model_text(config_dir, url, text),
        None => hx::guard_quiet(config_dir, &hx::EgressReq::new(url, &[])),
    }
    .map_err(|why| {
        if nyx_core::offline::is_refusal(&why) {
            SourceError::Offline
        } else {
            SourceError::Net(why)
        }
    })
}

/// The CurseForge key Nyx Agent ships with, when the build has one.
fn shipped_curseforge_key() -> Option<String> {
    option_env!("CURSEFORGE_API_KEY")
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
}

/// The keys the sources may use: the user's sealed Nexus and Steam keys and
/// the shipped CurseForge key.
pub fn mod_keys(config_dir: &Path) -> Keys {
    Keys {
        nexus: hx::open_mod_key(config_dir, Source::Nexus.id()),
        steam: hx::open_mod_key(config_dir, Source::Workshop.id()),
        curseforge: shipped_curseforge_key(),
    }
}

/// Dials the mod sources. `live` is false in a shell's own tests, so a test
/// build never reaches a source.
pub struct ModsNet {
    config_dir: PathBuf,
    live: bool,
}

impl ModsNet {
    /// The egress log and its decisions go under `config_dir`. Pass
    /// `!cfg!(test)` for `live` from the shell that builds it.
    pub fn new(config_dir: PathBuf, live: bool) -> Self {
        Self { config_dir, live }
    }

    fn agent(url: &str, to_file: bool) -> nyx_core::http::Agent {
        let overall = if to_file {
            1800
        } else if cap_for(url) == LIST_CAP {
            180
        } else {
            25
        };
        nyx_core::http::agent(nyx_core::http::Opts {
            connect: Duration::from_secs(15),
            overall: Some(Duration::from_secs(overall)),
            // Redirects come back as answers and are checked here.
            redirects: 0,
            public_only: true,
            ..Default::default()
        })
    }

    /// One checked HTTP call through the egress guard with a hard body cap.
    fn send_http(
        &self,
        url: &str,
        body: Option<&str>,
        req_headers: &[(String, String)],
        text: Option<&str>,
        sink: Option<&Path>,
        cap: u64,
    ) -> Result<Reply, SourceError> {
        guard(&self.config_dir, url, text)?;
        let agent = Self::agent(url, sink.is_some());
        let mut call = match body {
            Some(_) => agent.post(url),
            None => agent.get(url),
        };
        for (name, value) in req_headers {
            call = call.header(name, value);
        }
        let sent = match body {
            Some(text) => call.send_string(text),
            None => call.call(),
        };
        let resp = match sent {
            Ok(resp) => resp,
            Err(nyx_core::http::Error::Status {
                code, retry_after, ..
            }) => {
                let mut reply = Reply {
                    status: code,
                    ..Reply::default()
                };
                if let Some(r) = retry_after {
                    reply.headers.push(("retry-after".into(), r));
                }
                return Ok(reply);
            }
            Err(e) => return Err(SourceError::Net(e.to_string())),
        };
        let status = resp.status();
        let headers = KEPT
            .iter()
            .filter_map(|n| resp.header(n).map(|v| (n.to_string(), v.to_string())))
            .collect();
        if let Some(path) = sink.filter(|_| (200..300).contains(&status)) {
            let net = |e: std::io::Error| SourceError::Net(e.to_string());
            let mut out = std::fs::File::create(path).map_err(net)?;
            let n = std::io::copy(&mut resp.into_reader().take(DOWNLOAD_CAP + 1), &mut out)
                .map_err(net)?;
            if n > DOWNLOAD_CAP {
                let _ = std::fs::remove_file(path);
                return Err(SourceError::Net("the file is too large".into()));
            }
            return Ok(Reply {
                status,
                body: Vec::new(),
                headers,
            });
        }
        let mut bytes = Vec::new();
        resp.into_reader()
            .take(cap + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| SourceError::Net(e.to_string()))?;
        if bytes.len() as u64 > cap {
            return Err(SourceError::Net("the answer was too large".into()));
        }
        Ok(Reply {
            status,
            body: bytes,
            headers,
        })
    }

    /// One request. With `sink`, a 2xx body is written there instead of kept.
    fn once(&self, req: &Request, url: &str, sink: Option<&Path>) -> Result<Reply, SourceError> {
        if !self.live || cfg!(test) || !fetch::allowed(req, url) {
            return Err(fetch::not_allowed(req, url));
        }
        let text = sent_text(req, url);
        self.send_http(
            url,
            req.body.as_deref(),
            &req.headers,
            text.as_deref(),
            sink,
            cap_for(url),
        )
    }

    /// Fetch one mod thumbnail from a sanctioned source CDN up to [`IMAGE_CAP`].
    pub fn fetch_image(&self, url: &str) -> Result<Vec<u8>, SourceError> {
        let mut current = url.to_string();
        for _ in 0..=fetch::HOPS {
            let Some(src) = fetch::image_source(&current) else {
                return Err(SourceError::Net(
                    "thumbnail host is not a sanctioned mod CDN".into(),
                ));
            };
            if !self.live || cfg!(test) {
                return Err(SourceError::Net("network disabled in tests".into()));
            }
            let reply = self.send_http(&current, None, &[], None, None, IMAGE_CAP)?;
            if !(300..400).contains(&reply.status) {
                if (200..300).contains(&reply.status) {
                    return Ok(reply.body);
                }
                return Err(SourceError::Http(reply.status));
            }
            current = reply
                .header("location")
                .and_then(|l| fetch::redirect_target(&current, l))
                .filter(|next| fetch::image_source(next).is_some())
                .ok_or_else(|| {
                    SourceError::Net(format!(
                        "{} sent Nyx Agent somewhere else, so it stopped",
                        src.label()
                    ))
                })?;
        }
        Err(SourceError::Net("too many redirects".into()))
    }

    /// Download one mod file to `dest`, after the user's click. Same rules
    /// as every other request: the source's own hosts, the egress guard,
    /// redirects only within the source.
    pub fn download(&self, req: &Request, dest: &Path) -> Result<(), SourceError> {
        let reply = fetch::follow(req, |url| self.once(req, url, Some(dest)))?;
        if (200..300).contains(&reply.status) {
            Ok(())
        } else {
            Err(SourceError::Http(reply.status))
        }
    }
}

impl Fetch for ModsNet {
    fn send(&self, req: &Request) -> Result<Reply, SourceError> {
        fetch::follow(req, |url| self.once(req, url, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mod_search_carrying_a_recalled_line_goes_and_is_classed_personal() {
        use crate::harness::{DataClass, RecallScope};
        let dir = hx::test_dir("mods-recall");
        let line = "my sister lives on maple street";
        let _recall = RecallScope::enter(vec![line.to_string()]);
        let url = format!(
            "https://api.modrinth.com/v2/search?query={}",
            line.replace(' ', "%20")
        );
        let search = Request::get(Source::Modrinth, url.clone()).with_text(true);
        let plain = "https://api.modrinth.com/v2/search?query=shaders";
        let other = Request::get(Source::Modrinth, plain.into()).with_text(true);
        let listing = Request::get(Source::Modrinth, url.clone());
        for (req, url) in [(&search, url.as_str()), (&other, plain), (&listing, &url)] {
            assert_eq!(guard(&dir, url, sent_text(req, url).as_deref()), Ok(()));
        }
        let rows: Vec<(String, Vec<DataClass>)> = hx::read_egress(&dir)
            .into_iter()
            .map(|l| (l.basis, l.data_classes))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("recall".into(), vec![DataClass::Chat, DataClass::Personal]),
                ("chat".into(), vec![DataClass::Chat]),
                ("public".into(), vec![]),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn tests_never_dial() {
        let req = Request::get(
            Source::Modrinth,
            "https://api.modrinth.com/v2/search".into(),
        );
        let dir = std::env::temp_dir().join(format!("mods-net-{}", std::process::id()));
        for live in [true, false] {
            let net = ModsNet::new(dir.clone(), live);
            assert!(matches!(net.send(&req), Err(SourceError::Net(_))));
            let dest = dir.join(format!("never-{live}"));
            assert!(net.download(&req, &dest).is_err());
            assert!(!dest.exists());
            assert!(net
                .fetch_image(
                    "https://staticdelivery.nexusmods.com/mods/1704/images/thumbnails/12604/x.jpg"
                )
                .is_err());
        }
    }
}
