//! Which programs are worth timing: those whose output changed, and a sample of the rest to say
//! how much timing moves by itself.

use crate::listing::{Key, Listing};

/// How the programs to time are chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// Programs that took less than this in both passes are too short to time: never sampled.
    pub min_us: u64,
    /// How many unchanged programs to time beside the changed ones.
    pub sample: usize,
    pub seed: u64,
    /// The most changed programs to time; the rest are left out (and counted).
    pub max_changed: usize,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            min_us: 1_000,
            sample: 20,
            seed: 1,
            max_changed: 100,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// Programs both sides emit whose bytes differ, the largest size change first.
    pub changed: Vec<Key>,
    /// Unchanged programs, picked at random by the seed.
    pub sample: Vec<Key>,
    /// Changed programs left out because of `max_changed`.
    pub left_out: usize,
}

impl Selection {
    /// Everything to time, the changed programs first.
    pub fn all(&self) -> Vec<Key> {
        self.changed.iter().chain(&self.sample).cloned().collect()
    }
}

/// splitmix64: a small generator, the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Below `n`, for `n > 0`.
    fn below(&mut self, n: usize) -> usize {
        ((u128::from(self.next()) * n as u128) >> 64) as usize
    }
}

/// `n` of `pool`, picked by `seed`: the same ones for the same pool, `n` and seed.
pub fn pick(mut pool: Vec<Key>, n: usize, seed: u64) -> Vec<Key> {
    pool.sort();
    let mut rng = Rng(seed);
    let n = n.min(pool.len());
    for i in 0..n {
        let j = i + rng.below(pool.len() - i);
        pool.swap(i, j);
    }
    pool.truncate(n);
    pool.sort();
    pool
}

pub fn select(base: &Listing, head: &Listing, p: &Params) -> Selection {
    let mut changed: Vec<(&Key, u64)> = Vec::new();
    let mut pool: Vec<Key> = Vec::new();
    for (key, b) in &base.outputs {
        let Some(h) = head.outputs.get(key) else {
            continue;
        };
        if b != h {
            changed.push((key, b.size.abs_diff(h.size)));
        } else if let (Some(bt), Some(ht)) = (base.times.get(key), head.times.get(key))
            && bt.translate_us.min(ht.translate_us) >= p.min_us
        {
            pool.push(key.clone());
        }
    }
    changed.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let kept: Vec<Key> = changed
        .iter()
        .take(p.max_changed)
        .map(|(k, _)| (*k).clone())
        .collect();
    Selection {
        left_out: changed.len() - kept.len(),
        changed: kept,
        sample: pick(pool, p.sample, p.seed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::{Output, Times};
    use std::collections::BTreeSet;

    /// A side whose programs are `(key, microseconds, output size, digest)`.
    fn side(programs: &[(&str, u64, u64, u64)]) -> Listing {
        let mut l = Listing::default();
        for &(k, us, size, digest) in programs {
            l.times.insert(
                k.to_owned(),
                Times {
                    translate_us: us,
                    pipeline_us: 0,
                },
            );
            l.outputs.insert(k.to_owned(), Output { size, digest });
        }
        l
    }

    fn params() -> Params {
        Params {
            min_us: 1_000,
            sample: 2,
            seed: 7,
            max_changed: 10,
        }
    }

    fn keys(v: &[Key]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    #[test]
    fn programs_with_other_output_are_selected_largest_size_change_first() {
        let base = side(&[
            ("a", 5000, 100, 1),
            ("b", 5000, 100, 2),
            ("c", 5000, 100, 3),
        ]);
        let head = side(&[("a", 5000, 100, 1), ("b", 5000, 90, 9), ("c", 5000, 150, 8)]);
        let s = select(&base, &head, &params());
        assert_eq!(keys(&s.changed), ["c", "b"]);
        // Same size, other bytes, is a change too.
        let head = side(&[
            ("a", 5000, 100, 7),
            ("b", 5000, 100, 2),
            ("c", 5000, 100, 3),
        ]);
        assert_eq!(keys(&select(&base, &head, &params()).changed), ["a"]);
    }

    #[test]
    fn a_program_one_side_cannot_emit_is_no_candidate() {
        let base = side(&[("a", 5000, 100, 1), ("gone", 5000, 100, 1)]);
        let head = side(&[("a", 5000, 100, 1), ("new", 5000, 100, 1)]);
        let s = select(&base, &head, &params());
        assert!(s.changed.is_empty());
        assert_eq!(keys(&s.sample), ["a"]);
    }

    #[test]
    fn the_sample_is_unchanged_programs_long_enough_to_time() {
        let mut progs: Vec<(String, u64, u64, u64)> =
            (0..20).map(|i| (format!("u{i:02}"), 5000, 1, 1)).collect();
        progs.push(("short".into(), 10, 1, 1));
        let refs: Vec<(&str, u64, u64, u64)> = progs
            .iter()
            .map(|(k, a, b, c)| (k.as_str(), *a, *b, *c))
            .collect();
        let base = side(&refs);
        let mut head = side(&refs);
        // A changed program is no sample candidate.
        head.outputs.get_mut("u03").unwrap().digest = 99;
        let s = select(&base, &head, &params());
        assert_eq!(keys(&s.changed), ["u03"]);
        assert_eq!(s.sample.len(), 2);
        for k in &s.sample {
            assert!(k.starts_with('u') && k != "u03", "{k}");
        }
    }

    #[test]
    fn picks_are_repeatable_distinct_and_depend_on_the_seed() {
        let pool: Vec<Key> = (0..100).map(|i| format!("k{i:03}")).collect();
        let a = pick(pool.clone(), 10, 1);
        assert_eq!(a, pick(pool.iter().rev().cloned().collect(), 10, 1));
        assert_eq!(a.len(), 10);
        assert_eq!(a.iter().collect::<BTreeSet<_>>().len(), 10);
        assert_ne!(a, pick(pool.clone(), 10, 2));
        // More than there are: all of them.
        assert_eq!(pick(pool.clone(), 500, 1).len(), 100);
        assert!(pick(pool, 0, 1).is_empty());
        assert!(pick(Vec::new(), 5, 1).is_empty());
    }

    #[test]
    fn at_most_max_changed_are_kept_the_largest_first() {
        let base: Vec<(String, u64, u64, u64)> =
            (0..6).map(|i| (format!("p{i}"), 5000, 100, 1)).collect();
        let head: Vec<(String, u64, u64, u64)> = base
            .iter()
            .enumerate()
            .map(|(i, (k, t, _, _))| (k.clone(), *t, 100 + i as u64, 2))
            .collect();
        let as_side = |v: &[(String, u64, u64, u64)]| {
            let refs: Vec<(&str, u64, u64, u64)> = v
                .iter()
                .map(|(k, a, b, c)| (k.as_str(), *a, *b, *c))
                .collect();
            side(&refs)
        };
        let p = Params {
            max_changed: 3,
            ..params()
        };
        let s = select(&as_side(&base), &as_side(&head), &p);
        assert_eq!(keys(&s.changed), ["p5", "p4", "p3"]);
        assert_eq!(s.left_out, 3);
        assert_eq!(s.all().len(), 3 + s.sample.len());
    }

    #[test]
    fn identical_passes_select_only_a_sample() {
        let l = || side(&[("a", 5000, 1, 1), ("b", 5000, 1, 1), ("c", 5000, 1, 1)]);
        let s = select(&l(), &l(), &params());
        assert!(s.changed.is_empty());
        assert_eq!(s.sample.len(), 2);
        assert_eq!(s.left_out, 0);
    }
}
