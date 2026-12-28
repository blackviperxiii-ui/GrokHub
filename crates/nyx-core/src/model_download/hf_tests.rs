use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::sync::Mutex;

use super::super::{complete, download, part_label, sha256_hex, Opened, Step};
use super::*;
use crate::hf_gguf::{split_of, split_series};
use crate::local_setup::{LocalModel, ModelShard, ShardPlace};

fn gguf(tag: &str) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(b"GGUF");
    v.extend_from_slice(&3u32.to_le_bytes());
    v.extend_from_slice(&0u64.to_le_bytes());
    v.extend_from_slice(&1u64.to_le_bytes());
    v.extend_from_slice(&20u64.to_le_bytes());
    v.extend_from_slice(b"general.architecture");
    v.extend_from_slice(&8u32.to_le_bytes());
    v.extend_from_slice(&(tag.len() as u64).to_le_bytes());
    v.extend_from_slice(tag.as_bytes());
    v
}

fn tmp(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("nyx-hf-split-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

const P1: &str = "big-00001-of-00003.gguf";
const P2: &str = "big-00002-of-00003.gguf";
const P3: &str = "big-00003-of-00003.gguf";

/// A repo of named files. `stop` cuts one file off at a byte with a
/// non-retryable error, as a crash or a dead link would.
struct Repo {
    files: BTreeMap<String, Vec<u8>>,
    listed: BTreeMap<String, String>,
    opens: Mutex<Vec<(String, u64)>>,
    stop: Mutex<Option<(String, usize)>>,
}

impl Repo {
    fn new() -> Self {
        let files: BTreeMap<String, Vec<u8>> = [(P1, "llam1"), (P2, "llam2"), (P3, "llam3")]
            .into_iter()
            .map(|(f, t)| (f.to_string(), gguf(t)))
            .collect();
        let listed = files
            .iter()
            .map(|(f, b)| (f.clone(), sha256_hex(b)))
            .collect();
        Self {
            files,
            listed,
            opens: Mutex::new(Vec::new()),
            stop: Mutex::new(None),
        }
    }

    fn opens(&self) -> Vec<(String, u64)> {
        std::mem::take(&mut *self.opens.lock().unwrap())
    }
}

struct Cut(Cursor<Vec<u8>>);
impl Read for Cut {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.0.read(buf)? {
            0 => Err(std::io::Error::other("link went away")),
            n => Ok(n),
        }
    }
}

impl Fetch for Repo {
    fn open(&self, url: &str, offset: u64) -> Result<Opened, String> {
        let name = url.rsplit('/').next().unwrap().to_string();
        self.opens.lock().unwrap().push((name.clone(), offset));
        let body = self
            .files
            .get(&name)
            .ok_or_else(|| format!("{url}: status code 404"))?;
        let total = body.len() as u64;
        if offset >= total {
            return Err(format!("{url}: status code 416"));
        }
        let mut stop = self.stop.lock().unwrap();
        if let Some((f, at)) = stop.clone()
            && f == name
        {
            *stop = None;
            let head = body[offset as usize..at].to_vec();
            return Ok((Box::new(Cut(Cursor::new(head))), offset, Some(total)));
        }
        Ok((
            Box::new(Cursor::new(body[offset as usize..].to_vec())),
            offset,
            Some(total),
        ))
    }

    fn sha256(&self, _repo: &str, file: &str) -> Result<String, String> {
        let name = file.rsplit('/').next().unwrap();
        self.listed
            .get(name)
            .cloned()
            .ok_or_else(|| format!("no listing for {file}"))
    }
}

#[test]
fn split_series_names_every_part_from_any_one() {
    assert_eq!(
        split_series("Q4/Big-00002-of-00003.gguf").unwrap(),
        [
            "Q4/Big-00001-of-00003.gguf",
            "Q4/Big-00002-of-00003.gguf",
            "Q4/Big-00003-of-00003.gguf"
        ]
    );
    assert_eq!(split_series("plain.gguf").unwrap(), ["plain.gguf"]);
    assert!(split_of("x-00004-of-00003.gguf").is_none());
    assert!(split_of("x-+1-of-3.gguf").is_none());
    assert_eq!(
        split_series("x-00001-of-99999.gguf"),
        Err("x-00001-of-99999.gguf names 99999 parts; at most 256 can be downloaded.".into())
    );
}

#[test]
fn an_interrupted_shard_resumes_and_nothing_lands_until_all_are_checked() {
    let dir = tmp("resume");
    let repo = Repo::new();
    *repo.stop.lock().unwrap() = Some((P2.into(), 20));
    let err = download_hf(&dir, "acme/Big-GGUF", P1, &repo, &mut |_| {}).unwrap_err();
    assert_eq!(
        err,
        "The download of big-00002-of-00003.gguf stopped: link went away"
    );
    assert_eq!(repo.opens(), [(P1.into(), 0), (P2.into(), 0)]);
    // Part 1 is whole and checked but still waits as a `.part`.
    assert!(!dir.join(P1).exists() && !dir.join(P2).exists());
    assert_eq!(
        fs::read(dir.join(format!("{P1}.part"))).unwrap(),
        repo.files[P1]
    );
    assert_eq!(
        fs::metadata(dir.join(format!("{P2}.part"))).unwrap().len(),
        20
    );

    let mut parts = Vec::new();
    let got = download_hf(&dir, "acme/Big-GGUF", P1, &repo, &mut |p| {
        if let Progress::Part { index, count } = p {
            parts.push((index, count));
        }
    })
    .unwrap();
    assert_eq!(
        got,
        HfDownloaded {
            entry: dir.join(P1),
            parts: 3,
            already: false
        }
    );
    let whole = repo.files[P1].len() as u64;
    assert_eq!(
        repo.opens(),
        [(P1.into(), whole), (P2.into(), 20), (P3.into(), 0)]
    );
    assert_eq!(parts, [(1, 3), (2, 3), (3, 3)]);
    for f in [P1, P2, P3] {
        assert_eq!(fs::read(dir.join(f)).unwrap(), repo.files[f]);
        assert!(!dir.join(format!("{f}.part")).exists());
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_missing_part_is_fetched_from_any_part_of_the_series() {
    let dir = tmp("missing");
    let repo = Repo::new();
    fs::write(dir.join(P1), &repo.files[P1]).unwrap();
    fs::write(dir.join(P3), &repo.files[P3]).unwrap();
    let got = download_hf(
        &dir,
        "acme/Big-GGUF",
        "Q4_K_M/big-00003-of-00003.gguf",
        &repo,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(got.entry, dir.join(P1));
    assert_eq!(repo.opens(), [(P2.into(), 0)]);
    assert_eq!(fs::read(dir.join(P2)).unwrap(), repo.files[P2]);
    let again = download_hf(&dir, "acme/Big-GGUF", P2, &repo, &mut |_| {}).unwrap();
    assert!(again.already);
    assert!(repo.opens().is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_bad_shard_sha_is_quarantined_and_the_series_stays_unpublished() {
    let dir = tmp("bad");
    let mut repo = Repo::new();
    repo.files.insert(P2.into(), gguf("evil2"));
    let err = download_hf(&dir, "acme/Big-GGUF", P1, &repo, &mut |_| {}).unwrap_err();
    assert_eq!(
        err,
        "big-00002-of-00003.gguf didn't match Hugging Face's SHA-256, so it was quarantined as quarantine/big-00002-of-00003.gguf.bad-checksum and not installed. Download it again to retry."
    );
    assert_eq!(
        fs::read(dir.join("quarantine").join(format!("{P2}.bad-checksum"))).unwrap(),
        gguf("evil2")
    );
    assert!(!dir.join(P1).exists() && !dir.join(P2).exists());
    assert!(!dir.join(format!("{P2}.part")).exists());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_part_without_a_sha_stops_the_series_before_any_download() {
    let dir = tmp("nosha");
    let mut repo = Repo::new();
    repo.listed.insert(P3.into(), "not-a-hash".into());
    let err = download_hf(&dir, "acme/Big-GGUF", P1, &repo, &mut |_| {}).unwrap_err();
    assert_eq!(
        err,
        "Couldn't verify Hugging Face checksum: acme/Big-GGUF lists no valid SHA-256 for big-00003-of-00003.gguf."
    );
    assert!(repo.opens().is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_name_clash_moves_the_whole_series_together() {
    let dir = tmp("clash");
    let repo = Repo::new();
    fs::write(dir.join(P2), gguf("other")).unwrap();
    let got = download_hf(&dir, "acme/Big-GGUF", P1, &repo, &mut |_| {}).unwrap();
    assert_eq!(got.entry, dir.join(format!("acme_Big-GGUF_{P1}")));
    for f in [P1, P2, P3] {
        assert_eq!(
            fs::read(dir.join(format!("acme_Big-GGUF_{f}"))).unwrap(),
            repo.files[f]
        );
    }
    assert_eq!(fs::read(dir.join(P2)).unwrap(), gguf("other"));
    let _ = fs::remove_dir_all(dir);
}

fn catalog_model(repo: &Repo, take: usize) -> LocalModel {
    let shards: Vec<ModelShard> = [P1, P2, P3]
        .into_iter()
        .take(take)
        .map(|f| ModelShard {
            file: f,
            sha256: sha256_hex(&repo.files[f]).leak(),
            bytes: repo.files[f].len() as u64,
            place: ShardPlace::Mem,
        })
        .collect();
    let base = *crate::local_setup::local_models()
        .iter()
        .find(|m| m.is_chat())
        .unwrap();
    LocalModel {
        id: "split-test",
        name: "Split Test",
        repo: "acme/Big-GGUF",
        revision: None,
        file: P1,
        remote_file: None,
        sha256: shards[0].sha256,
        shards: shards.leak(),
        parts: &[],
        template_file: None,
        template_sha256: None,
        ..base
    }
}

#[test]
fn catalog_shards_resume_each_part_and_publish_together() {
    let dir = tmp("catalog");
    let repo = Repo::new();
    let m = catalog_model(&repo, 3);
    *repo.stop.lock().unwrap() = Some((P3.into(), 10));
    let out = download(&dir, &m, &repo, &Control::default(), &mut |_| {});
    assert!(
        matches!(
            out,
            Outcome::Failed {
                step: Step::Download,
                ..
            }
        ),
        "{out:?}"
    );
    assert_eq!(repo.opens(), [(P2.into(), 0), (P3.into(), 0)]);
    // Part 2 finished and was checked, yet waits unpublished.
    assert!(!dir.join(P2).exists());
    assert_eq!(
        fs::read(dir.join(format!("{P2}.part"))).unwrap(),
        repo.files[P2]
    );

    let mut parts = Vec::new();
    let out = download(&dir, &m, &repo, &Control::default(), &mut |p| {
        if let Progress::Part { index, count } = p {
            parts.push((index, count));
        }
    });
    assert!(matches!(out, Outcome::Done(_)), "{out:?}");
    assert_eq!(repo.opens(), [(P3.into(), 10), (P1.into(), 0)]);
    assert_eq!(parts, [(2, 3), (3, 3), (1, 3)]);
    assert!(complete(&dir, &m));

    fs::remove_file(dir.join(P3)).unwrap();
    assert!(!complete(&dir, &m));
    let out = download(&dir, &m, &repo, &Control::default(), &mut |_| {});
    assert!(matches!(out, Outcome::Done(_)), "{out:?}");
    assert_eq!(repo.opens(), [(P3.into(), 0)]);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_catalog_shard_with_a_bad_sha_is_quarantined() {
    let dir = tmp("catalog-bad");
    let mut repo = Repo::new();
    let m = catalog_model(&repo, 3);
    repo.files.insert(P3.into(), gguf("evil3"));
    let out = download(&dir, &m, &repo, &Control::default(), &mut |_| {});
    assert_eq!(out, Outcome::BadChecksum);
    assert_eq!(
        fs::read(dir.join("quarantine").join(format!("{P3}.bad-checksum"))).unwrap(),
        gguf("evil3")
    );
    assert!(!dir.join(P1).exists() && !dir.join(P2).exists() && !dir.join(P3).exists());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn the_catalog_must_pin_a_sha_for_every_part() {
    let dir = tmp("catalog-pin");
    let repo = Repo::new();
    let partial = catalog_model(&repo, 2);
    assert_eq!(
        download(&dir, &partial, &repo, &Control::default(), &mut |_| {}),
        Outcome::Failed {
            step: Step::Checksum,
            why: "The catalog has no SHA-256 for big-00003-of-00003.gguf, a part of Split Test, so it wasn't downloaded.".into()
        }
    );
    let unpinned = LocalModel {
        file: "solo.gguf",
        sha256: "",
        shards: &[],
        ..partial
    };
    assert_eq!(
        download(&dir, &unpinned, &repo, &Control::default(), &mut |_| {}),
        Outcome::Failed {
            step: Step::Checksum,
            why: "The catalog has no valid SHA-256 for solo.gguf, so Split Test wasn't downloaded."
                .into()
        }
    );
    assert!(repo.opens().is_empty());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_failed_publish_puts_the_moved_parts_back() {
    let dir = tmp("publish");
    let a = dir.join(P2);
    fs::write(dir.join(format!("{P2}.part")), b"two").unwrap();
    let b = dir.join(P1);
    assert!(publish(&[a.clone(), b]).is_err());
    assert!(!a.exists());
    assert_eq!(fs::read(dir.join(format!("{P2}.part"))).unwrap(), b"two");
    assert_eq!(part_label(Some((2, 3))), " (part 2/3)");
    assert_eq!(part_label(None), "");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_catalog_pin_binds_the_browse_only_when_it_tracks_main() {
    let dir = tmp("browse-pin");
    let mut repo = Repo::new();
    let pinned = crate::local_setup::model_by_id("qwen4-35b-a3b-uncensored-q4_k_m").unwrap();
    assert_ne!(pinned.revision_or_main(), "main");
    for (s, tag) in pinned.shards.iter().zip(["new01", "new02"]) {
        repo.files.insert(s.file.into(), gguf(tag));
        repo.listed.insert(s.file.into(), sha256_hex(&gguf(tag)));
    }
    let got = download_hf(&dir, pinned.repo, pinned.file, &repo, &mut |_| {}).unwrap();
    assert_eq!(got.parts, 2);
    assert_eq!(fs::read(&got.entry).unwrap(), gguf("new01"));

    let tracked = crate::local_setup::model_by_id("gemma-4-26b-a4b-it-abliterated-q4_k").unwrap();
    assert_eq!(tracked.revision_or_main(), "main");
    repo.listed
        .insert(tracked.file.into(), sha256_hex(&gguf("other")));
    let err = download_hf(&dir, tracked.repo, tracked.file, &repo, &mut |_| {}).unwrap_err();
    assert!(
        err.starts_with(&format!(
            "Hugging Face now lists a different file for {}",
            tracked.file
        )),
        "{err}"
    );
    let _ = fs::remove_dir_all(dir);
}
