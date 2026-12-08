//! The numbers of a pass, and how they spread over the repeats.

use std::collections::BTreeMap;

use crate::output::{Creation, PassOutput};

/// Creations slower than these are counted: about the time of a load from a blob the driver can
/// use (a few ms) is well under the first, a full compile is usually over the second.
pub const SLOW_MS: [u64; 2] = [100, 500];

/// One pass, summed up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PassStats {
    pub n: u64,
    pub loaded_with_blob: u64,
    pub made_without_blob: u64,
    pub failed: u64,
    pub over_100: u64,
    pub over_500: u64,
    pub median_us: u64,
    pub p90_us: u64,
    pub max_us: u64,
    pub sum_us: u64,
    pub wall_us: u64,
}

/// The value at quantile `q` of sorted values (nearest rank), 0 for none.
pub fn quantile(sorted: &[u64], q: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[((sorted.len() - 1) as f64 * q).round() as usize]
}

fn sorted_times<'a>(creations: impl Iterator<Item = &'a Creation>) -> Vec<u64> {
    let mut times: Vec<u64> = creations.map(|c| c.us).collect();
    times.sort_unstable();
    times
}

fn over(sorted: &[u64], ms: u64) -> u64 {
    sorted.iter().filter(|&&us| us > ms * 1000).count() as u64
}

pub fn pass_stats(pass: &PassOutput) -> PassStats {
    let times = sorted_times(pass.creations.iter());
    PassStats {
        n: times.len() as u64,
        loaded_with_blob: pass.loaded_with_blob,
        made_without_blob: pass.made_without_blob,
        failed: pass.creations.iter().filter(|c| !c.ok).count() as u64,
        over_100: over(&times, SLOW_MS[0]),
        over_500: over(&times, SLOW_MS[1]),
        median_us: quantile(&times, 0.5),
        p90_us: quantile(&times, 0.9),
        max_us: times.last().copied().unwrap_or(0),
        sum_us: times.iter().sum(),
        wall_us: pass.wall_us,
    }
}

/// The creations of a pass with one number of static samplers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    pub pipelines: u64,
    pub over_100: u64,
    pub over_500: u64,
}

/// A pass's creations by their static samplers, fewest first.
pub fn by_samplers(pass: &PassOutput) -> BTreeMap<u32, Bucket> {
    let mut groups: BTreeMap<u32, Vec<&Creation>> = BTreeMap::new();
    for c in &pass.creations {
        groups.entry(c.samplers).or_default().push(c);
    }
    groups
        .into_iter()
        .map(|(samplers, cs)| {
            let times = sorted_times(cs.into_iter());
            let bucket = Bucket {
                pipelines: times.len() as u64,
                over_100: over(&times, SLOW_MS[0]),
                over_500: over(&times, SLOW_MS[1]),
            };
            (samplers, bucket)
        })
        .collect()
}

/// How one number spread over the repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spread {
    pub median: u64,
    pub min: u64,
    pub max: u64,
}

pub fn spread(values: &[u64]) -> Option<Spread> {
    let mut v = values.to_vec();
    v.sort_unstable();
    let (&min, &max) = (v.first()?, v.last()?);
    let mid = v.len() / 2;
    let median = if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v[mid - 1] + v[mid]) / 2
    };
    Some(Spread { median, min, max })
}

/// How head's repeats compare with base's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Every repeat of head is under every repeat of base.
    Lower,
    /// Every repeat of head is over every repeat of base.
    Higher,
    /// The repeats overlap: no difference beyond their spread.
    Within,
}

pub fn verdict(base: Spread, head: Spread) -> Verdict {
    if head.max < base.min {
        Verdict::Lower
    } else if head.min > base.max {
        Verdict::Higher
    } else {
        Verdict::Within
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(us: u64, samplers: u32) -> Creation {
        Creation {
            us,
            ok: true,
            compute: true,
            samplers,
            key: format!("{us:032x}"),
        }
    }

    fn pass(times: &[(u64, u32)]) -> PassOutput {
        PassOutput {
            creations: times.iter().map(|&(us, s)| made(us, s)).collect(),
            loaded_with_blob: 3,
            made_without_blob: 1,
            wall_us: 7,
            ..PassOutput::default()
        }
    }

    #[test]
    fn a_pass_is_counted_and_timed() {
        let mut p = pass(&[
            (1_000, 0),
            (100_000, 0),
            (100_001, 6),
            (600_000, 6),
            (2_000, 0),
        ]);
        p.creations[0].ok = false;
        let s = pass_stats(&p);
        assert_eq!(
            (s.n, s.loaded_with_blob, s.made_without_blob, s.failed),
            (5, 3, 1, 1)
        );
        // Over is strictly over: 100 ms itself is not slow.
        assert_eq!((s.over_100, s.over_500), (2, 1));
        assert_eq!(
            (s.median_us, s.p90_us, s.max_us),
            (100_000, 600_000, 600_000)
        );
        assert_eq!((s.sum_us, s.wall_us), (803_001, 7));
    }

    #[test]
    fn an_empty_pass_is_all_zero() {
        let s = pass_stats(&PassOutput::default());
        assert_eq!(s, PassStats::default());
    }

    #[test]
    fn quantiles_are_nearest_rank() {
        let v: Vec<u64> = (1..=10).collect();
        assert_eq!(
            (quantile(&v, 0.0), quantile(&v, 0.5), quantile(&v, 0.9)),
            (1, 6, 9)
        );
        assert_eq!(quantile(&v, 1.0), 10);
        assert_eq!(quantile(&[], 0.5), 0);
    }

    #[test]
    fn creations_group_by_their_static_samplers() {
        let p = pass(&[
            (1_000, 0),
            (900_000, 6),
            (200_000, 6),
            (5_000, 8),
            (700_000, 8),
        ]);
        let b = by_samplers(&p);
        assert_eq!(b.keys().copied().collect::<Vec<_>>(), [0, 6, 8]);
        let at = |n| (b[&n].pipelines, b[&n].over_100, b[&n].over_500);
        assert_eq!(at(0), (1, 0, 0));
        assert_eq!(at(6), (2, 2, 1));
        assert_eq!(at(8), (2, 1, 1));
    }

    #[test]
    fn spreads_and_verdicts() {
        assert_eq!(
            spread(&[19, 0, 18]),
            Some(Spread {
                median: 18,
                min: 0,
                max: 19
            })
        );
        assert_eq!(
            spread(&[4, 2]),
            Some(Spread {
                median: 3,
                min: 2,
                max: 4
            })
        );
        assert_eq!(spread(&[]), None);
        let s = |v: &[u64]| spread(v).unwrap();
        assert_eq!(verdict(s(&[19, 19, 19]), s(&[0, 0, 0])), Verdict::Lower);
        assert_eq!(verdict(s(&[0, 0, 0]), s(&[19, 18, 19])), Verdict::Higher);
        // One repeat of base as slow as head's: a coin, not a difference.
        assert_eq!(verdict(s(&[0, 19, 0]), s(&[19, 19, 19])), Verdict::Within);
        assert_eq!(verdict(s(&[0, 0]), s(&[0, 0])), Verdict::Within);
    }
}
