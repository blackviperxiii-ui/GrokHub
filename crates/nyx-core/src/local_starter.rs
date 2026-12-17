//! Starter capability priors for user-installed GGUFs with no catalog row.
//!
//! The size-bucket table below is the single source of provisional scores
//! [`crate::local_discover`] finds register into the Local router. Bigger
//! buckets never score lower. Scores stay below catalog chat models of a
//! similar download size (clamped one point under the weakest peer).

use crate::local_setup::{local_models, LocalModel};
use crate::local_skills::{self, Skills};

/// File-size buckets for provisional starter scores (MiB on disk).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SizeBucket {
    /// Under 1.5 GiB (sub-3B class).
    Xs,
    /// 1.5–4 GiB (about 3–7B).
    S,
    /// 4–8 GiB (about 7–14B).
    M,
    /// 8–16 GiB (about 14–30B).
    L,
    /// 16 GiB and up (30B+).
    Xl,
}

impl SizeBucket {
    /// Inclusive low and exclusive high file size in MiB (`None` high = open).
    pub fn range_mb(self) -> (u64, Option<u64>) {
        match self {
            Self::Xs => (0, Some(1_500)),
            Self::S => (1_500, Some(4_000)),
            Self::M => (4_000, Some(8_000)),
            Self::L => (8_000, Some(16_000)),
            Self::Xl => (16_000, None),
        }
    }

    pub fn from_file_mb(file_mb: u64) -> Self {
        match file_mb {
            0..1_500 => Self::Xs,
            1_500..4_000 => Self::S,
            4_000..8_000 => Self::M,
            8_000..16_000 => Self::L,
            _ => Self::Xl,
        }
    }
}

/// Documented size-bucket starter table (quality / chat / code / reason / long).
/// Bigger buckets never score lower on any column.
///
/// | Bucket | file_mb        | quality | chat | code | reason | long |
/// |--------|----------------|---------|------|------|--------|------|
/// | xs     | 0 .. 1_499     | 28      | 28   | 26   | 26     | 22   |
/// | s      | 1_500 .. 3_999 | 35      | 35   | 33   | 33     | 30   |
/// | m      | 4_000 .. 7_999 | 45      | 45   | 42   | 42     | 40   |
/// | l      | 8_000 .. 15_999| 55      | 54   | 52   | 52     | 50   |
/// | xl     | 16_000+        | 62      | 60   | 58   | 58     | 56   |
pub fn raw_skills(bucket: SizeBucket) -> Skills {
    match bucket {
        SizeBucket::Xs => Skills {
            quality: 28,
            chat: 28,
            code: 26,
            reason: 26,
            write: 26,
            long: 22,
            adult: 26,
        },
        SizeBucket::S => Skills {
            quality: 35,
            chat: 35,
            code: 33,
            reason: 33,
            write: 33,
            long: 30,
            adult: 33,
        },
        SizeBucket::M => Skills {
            quality: 45,
            chat: 45,
            code: 42,
            reason: 42,
            write: 42,
            long: 40,
            adult: 42,
        },
        SizeBucket::L => Skills {
            quality: 55,
            chat: 54,
            code: 52,
            reason: 52,
            write: 52,
            long: 50,
            adult: 52,
        },
        SizeBucket::Xl => Skills {
            quality: 62,
            chat: 60,
            code: 58,
            reason: 58,
            write: 58,
            long: 56,
            adult: 58,
        },
    }
}

/// Catalog chat models whose download size sits in the same bucket as `file_mb`.
fn peers(file_mb: u64) -> impl Iterator<Item = &'static LocalModel> {
    let bucket = SizeBucket::from_file_mb(file_mb);
    let (lo, hi) = bucket.range_mb();
    local_models().iter().filter(move |m| {
        m.is_chat()
            && m.download_mb >= lo
            && hi.is_none_or(|h| m.download_mb < h)
    })
}

/// One under the weakest catalog chat quality in this size bucket, when any.
pub fn catalog_ceiling(file_mb: u64) -> Option<u8> {
    peers(file_mb)
        .map(|m| local_skills::resolved(m).quality)
        .min()
        .map(|q| q.saturating_sub(1))
}

fn clamp_skill(v: u8, ceiling: Option<u8>) -> u8 {
    match ceiling {
        Some(c) => v.min(c),
        None => v,
    }
}

/// Provisional starter skills for a GGUF of `file_mb`, never above a catalog
/// chat model of the same size bucket.
pub fn starter_skills(file_mb: u64) -> Skills {
    let raw = raw_skills(SizeBucket::from_file_mb(file_mb));
    let ceil = catalog_ceiling(file_mb);
    Skills {
        quality: clamp_skill(raw.quality, ceil),
        chat: clamp_skill(raw.chat, ceil),
        code: clamp_skill(raw.code, ceil),
        reason: clamp_skill(raw.reason, ceil),
        write: clamp_skill(raw.write, ceil),
        long: clamp_skill(raw.long, ceil),
        adult: clamp_skill(raw.adult, ceil),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bigger_buckets_never_score_lower() {
        let order = [
            SizeBucket::Xs,
            SizeBucket::S,
            SizeBucket::M,
            SizeBucket::L,
            SizeBucket::Xl,
        ];
        for w in order.windows(2) {
            let a = raw_skills(w[0]);
            let b = raw_skills(w[1]);
            for (name, lo, hi) in [
                ("quality", a.quality, b.quality),
                ("chat", a.chat, b.chat),
                ("code", a.code, b.code),
                ("reason", a.reason, b.reason),
                ("long", a.long, b.long),
            ] {
                assert!(
                    hi >= lo,
                    "{name}: {:?}={lo} then {:?}={hi}",
                    w[0],
                    w[1]
                );
            }
        }
    }

    #[test]
    fn starter_stays_at_or_below_catalog_peers() {
        for mb in [0_u64, 2_000, 5_000, 10_000, 20_000] {
            let s = starter_skills(mb);
            if let Some(ceil) = catalog_ceiling(mb) {
                assert!(s.quality <= ceil, "mb={mb} quality={} ceil={ceil}", s.quality);
                assert!(s.chat <= ceil);
                assert!(s.code <= ceil);
                assert!(s.reason <= ceil);
                assert!(s.long <= ceil);
            }
        }
        // Granite (2140 MiB, quality 38) lives in S: starter must be ≤ 37.
        let s = starter_skills(2_140);
        assert!(s.quality <= 37, "{}", s.quality);
    }

    #[test]
    fn bucket_edges_match_the_table() {
        assert_eq!(SizeBucket::from_file_mb(0), SizeBucket::Xs);
        assert_eq!(SizeBucket::from_file_mb(1_499), SizeBucket::Xs);
        assert_eq!(SizeBucket::from_file_mb(1_500), SizeBucket::S);
        assert_eq!(SizeBucket::from_file_mb(3_999), SizeBucket::S);
        assert_eq!(SizeBucket::from_file_mb(4_000), SizeBucket::M);
        assert_eq!(SizeBucket::from_file_mb(7_999), SizeBucket::M);
        assert_eq!(SizeBucket::from_file_mb(8_000), SizeBucket::L);
        assert_eq!(SizeBucket::from_file_mb(15_999), SizeBucket::L);
        assert_eq!(SizeBucket::from_file_mb(16_000), SizeBucket::Xl);
    }
}
