//! The markdown report: per pass, base against head, over the repeats.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use crate::options::{DriverCache, Kind};
use crate::output::PassOutput;
use crate::stats::{self, PassStats, Verdict};

/// One side's passes in one repeat, in order.
#[derive(Debug, Clone, Default)]
pub struct Run {
    pub passes: Vec<PassOutput>,
}

/// Everything measured of one revision.
#[derive(Debug, Clone)]
pub struct Side {
    pub label: String,
    pub runs: Vec<Run>,
}

/// What the report says about how it was measured.
#[derive(Debug, Clone)]
pub struct Meta {
    pub count: usize,
    pub kind: Kind,
    pub threads: usize,
    pub passes: usize,
    pub repeats: usize,
    pub driver_cache: DriverCache,
    pub shader_replace: bool,
    /// How the bench ran, e.g. under Wine with which DLLs.
    pub runner: String,
    /// Base and head are one commit: an A/A run, whose differences are noise.
    pub same_revision: bool,
    /// Per side: how its bench was had (built, from the cache, given).
    pub builds: [String; 2],
    pub runs_wall_us: u64,
    pub total_wall_us: u64,
}

pub fn fmt_duration(us: u64) -> String {
    match us {
        0..1_000 => format!("{us} us"),
        1_000..1_000_000 => format!("{}.{} ms", us / 1_000, us % 1_000 / 100),
        1_000_000..60_000_000 => format!("{}.{} s", us / 1_000_000, us % 1_000_000 / 100_000),
        _ => format!(
            "{} min {:02} s",
            us / 60_000_000,
            us % 60_000_000 / 1_000_000
        ),
    }
}

/// Each repeat's value, in order: `19, 19, 0`.
fn each(values: &[u64]) -> String {
    let v: Vec<String> = values.iter().map(u64::to_string).collect();
    v.join(", ")
}

/// The median over the repeats, and their range when they differ: `1.2 ms (1.0-1.4 ms)`.
fn timed(values: &[u64]) -> String {
    match stats::spread(values) {
        None => "-".to_owned(),
        Some(s) if s.min == s.max => fmt_duration(s.median),
        Some(s) => format!(
            "{} ({} - {})",
            fmt_duration(s.median),
            fmt_duration(s.min),
            fmt_duration(s.max)
        ),
    }
}

/// The stats of pass `i` of every run (runs without it are left out).
fn pass_stats(runs: &[Run], i: usize) -> Vec<PassStats> {
    runs.iter()
        .filter_map(|r| r.passes.get(i))
        .map(stats::pass_stats)
        .collect()
}

/// The rows of one pass's table: a column per group of runs.
fn pass_table(out: &mut String, columns: &[(String, Vec<PassStats>)]) {
    let names: Vec<&str> = columns.iter().map(|(n, _)| n.as_str()).collect();
    let _ = writeln!(out, "| | {} |", names.join(" | "));
    let _ = writeln!(out, "| --- |{}", " --- |".repeat(columns.len()));
    type Get = fn(&PassStats) -> u64;
    let counts: [(&str, Get); 6] = [
        ("creations", |s| s.n),
        ("loaded with a blob", |s| s.loaded_with_blob),
        ("made without a blob", |s| s.made_without_blob),
        ("failed", |s| s.failed),
        ("over 100 ms", |s| s.over_100),
        ("over 500 ms", |s| s.over_500),
    ];
    let times: [(&str, Get); 5] = [
        ("median", |s| s.median_us),
        ("p90", |s| s.p90_us),
        ("max", |s| s.max_us),
        ("sum", |s| s.sum_us),
        ("wall", |s| s.wall_us),
    ];
    for (name, get) in counts {
        let cells: Vec<String> = columns
            .iter()
            .map(|(_, s)| each(&s.iter().map(get).collect::<Vec<_>>()))
            .collect();
        let _ = writeln!(out, "| {name} | {} |", cells.join(" | "));
    }
    for (name, get) in times {
        let cells: Vec<String> = columns
            .iter()
            .map(|(_, s)| timed(&s.iter().map(get).collect::<Vec<_>>()))
            .collect();
        let _ = writeln!(out, "| {name} | {} |", cells.join(" | "));
    }
}

/// Per repeat and number of static samplers: (pipelines, over 100 ms, over 500 ms).
type Buckets = BTreeMap<u32, Vec<stats::Bucket>>;

fn buckets(runs: &[Run], i: usize) -> Buckets {
    let mut out: Buckets = BTreeMap::new();
    for pass in runs.iter().filter_map(|r| r.passes.get(i)) {
        for (samplers, b) in stats::by_samplers(pass) {
            out.entry(samplers).or_default().push(b);
        }
    }
    out
}

/// The slow creations of one pass by their static samplers, a pair of columns per group of
/// runs; only the numbers of samplers some creation has.
fn sampler_table(out: &mut String, columns: &[(String, Buckets)]) {
    let all: BTreeSet<u32> = columns
        .iter()
        .flat_map(|(_, b)| b.keys().copied())
        .collect();
    let mut head = String::from("| static samplers | pipelines |");
    for (name, _) in columns {
        let _ = write!(head, " {name} over 100 ms | {name} over 500 ms |");
    }
    let _ = writeln!(out, "{head}");
    let _ = writeln!(out, "| --- | --- |{}", " --- | --- |".repeat(columns.len()));
    for samplers in all {
        let pipelines: BTreeSet<u64> = columns
            .iter()
            .filter_map(|(_, b)| b.get(&samplers))
            .flatten()
            .map(|b| b.pipelines)
            .collect();
        let pipelines: Vec<String> = pipelines.iter().map(u64::to_string).collect();
        let mut row = format!("| {samplers} | {} |", pipelines.join(" or "));
        for (_, b) in columns {
            let some = b.get(&samplers).map(Vec::as_slice).unwrap_or_default();
            let get = |f: fn(&stats::Bucket) -> u64| each(&some.iter().map(f).collect::<Vec<_>>());
            let _ = write!(row, " {} | {} |", get(|b| b.over_100), get(|b| b.over_500));
        }
        let _ = writeln!(out, "{row}");
    }
}

fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// Head's median against base's, as a signed percentage with one decimal. Times are not judged:
/// a few repeats of a continuous number are apart by chance (an A/A shows how far).
fn change(base: &[u64], head: &[u64]) -> String {
    let (Some(b), Some(h)) = (stats::spread(base), stats::spread(head)) else {
        return "-".to_owned();
    };
    if b.median == 0 {
        return "-".to_owned();
    }
    let tenths = (i128::from(h.median) - i128::from(b.median)) * 1000 / i128::from(b.median);
    let sign = if tenths < 0 { '-' } else { '+' };
    format!("{sign}{}.{}%", tenths.abs() / 10, tenths.abs() % 10)
}

/// What base's and head's values over the repeats say; one repeat says nothing.
fn verdict_words(base: &[u64], head: &[u64]) -> &'static str {
    let (Some(b), Some(h)) = (stats::spread(base), stats::spread(head)) else {
        return "nothing to compare";
    };
    if base.len() < 2 || head.len() < 2 {
        return "one repeat, no spread to judge by";
    }
    match stats::verdict(b, h) {
        Verdict::Lower => "lower in every repeat",
        Verdict::Higher => "higher in every repeat",
        Verdict::Within => "within the repeats' spread",
    }
}

/// Head's creations over 500 ms in its last pass, per repeat.
pub fn slow_in_last_pass(side: &Side, passes: usize) -> Vec<u64> {
    pass_stats(&side.runs, passes - 1)
        .iter()
        .map(|s| s.over_500)
        .collect()
}

fn pass_title(i: usize) -> String {
    if i == 0 {
        "Pass 1: compiles and writes the blobs".to_owned()
    } else {
        format!("Pass {}: creates from the blobs", i + 1)
    }
}

/// Things a reader must know before trusting the numbers.
fn warnings(meta: &Meta, base: &Side, head: &Side, cross: Option<&[Run]>) -> Vec<String> {
    let mut out = Vec::new();
    let all = || {
        [base, head]
            .into_iter()
            .flat_map(|s| s.runs.iter())
            .chain(cross.into_iter().flatten())
            .flat_map(|r| r.passes.iter())
    };
    let adapters: BTreeSet<String> = all()
        .filter_map(|p| p.adapter.as_ref())
        .map(|a| a.describe())
        .collect();
    if adapters.len() > 1 {
        let list: Vec<&str> = adapters.iter().map(String::as_str).collect();
        out.push(format!(
            "the passes ran on different adapters: {}",
            list.join("; ")
        ));
    }
    if all().any(|p| p.adapter.as_ref().is_some_and(|a| a.vendor == "0000")) {
        out.push(
            "an adapter reported vendor 0000 (Wine's own dxgi does): code that asks for the \
             GPU's vendor took another path than in the game; run with DXVK's dxgi (`--proton`)"
                .to_owned(),
        );
    }
    let picked = |s: &Side| -> Option<BTreeSet<String>> {
        let first = s.runs.first()?.passes.first()?;
        Some(first.creations.iter().map(|c| c.key.clone()).collect())
    };
    if let (Some(b), Some(h)) = (picked(base), picked(head))
        && b != h
    {
        out.push(format!(
            "the sides picked different pipelines from the lists ({} only base's, {} only \
             head's): the numbers are not of the same work",
            b.difference(&h).count(),
            h.difference(&b).count()
        ));
    }
    // In the cross-store, head's misses are what it measures (a store from another build).
    let from_blobs_without = [base, head].iter().any(|s| {
        s.runs
            .iter()
            .any(|r| r.passes.iter().skip(1).any(|p| p.made_without_blob > 0))
    });
    if from_blobs_without {
        out.push(
            "a pass after the first made pipelines without a blob: their names missed the \
             store the first pass wrote, so those creations are compiles, not loads"
                .to_owned(),
        );
    }
    if all().any(|p| p.writes_left > 0) {
        out.push(
            "a pass ended with blob writes still queued: the next pass had fewer blobs to read"
                .to_owned(),
        );
    }
    if meta.driver_cache == DriverCache::Private {
        out.push(
            "the driver's disk cache was on (`--driver-cache private`): a pass after the first \
             can be fast from it, whether or not the blob served the driver"
                .to_owned(),
        );
    }
    out
}

pub fn render(meta: &Meta, base: &Side, head: &Side, cross: Option<&[Run]>) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "### pipeline-ab: `{}` -> `{}`\n",
        base.label, head.label
    );
    if meta.same_revision {
        let _ = writeln!(
            out,
            "A/A: both sides are the same commit, so every difference below is noise.\n"
        );
    }
    let kind = match meta.kind {
        Kind::Compute => "compute pipelines",
        Kind::Drawn => "graphics pipelines drawn in an earlier run",
        Kind::Both => {
            "compute pipelines and graphics pipelines drawn in an earlier run, as a warm start"
        }
    };
    let _ = writeln!(
        out,
        "Offline warm starts: up to {} listed {kind}, {} creation threads, the driver's disk \
         cache {}, replacement shaders {}. {} per side, alternating; in each, pass 1 writes \
         the side's own blobs to an empty store and {} from them. {}.\n",
        meta.count,
        meta.threads,
        match meta.driver_cache {
            DriverCache::Off => "off",
            DriverCache::Private => "in a private folder per side and repeat",
        },
        if meta.shader_replace { "on" } else { "off" },
        plural(meta.repeats, "repeat"),
        if meta.passes == 2 {
            "pass 2 creates".to_owned()
        } else {
            format!("passes 2-{} create", meta.passes)
        },
        meta.runner
    );
    let first = [base, head].map(|s| s.runs.first().and_then(|r| r.passes.first()));
    if let [Some(b), Some(h)] = first {
        let computes = |p: &PassOutput| p.creations.iter().filter(|c| c.compute).count();
        let _ = writeln!(
            out,
            "Picked: base {} ({} compute), head {} ({} compute). Adapter: {}.\n",
            b.creations.len(),
            computes(b),
            h.creations.len(),
            computes(h),
            b.adapter
                .as_ref()
                .map_or_else(|| "not reported".to_owned(), |a| a.describe())
        );
    }
    let warnings = warnings(meta, base, head, cross);
    for w in &warnings {
        let _ = writeln!(out, "- **Warning:** {w}");
    }
    if !warnings.is_empty() {
        out.push('\n');
    }

    // The headline: the last pass's slow creations.
    let last = meta.passes - 1;
    let slow = [base, head].map(|s| slow_in_last_pass(s, meta.passes));
    let sums = [base, head].map(|s| {
        pass_stats(&s.runs, last)
            .iter()
            .map(|p| p.sum_us)
            .collect::<Vec<_>>()
    });
    if !slow[0].is_empty() && !slow[1].is_empty() {
        let _ = writeln!(
            out,
            "**Pass {}, creations over 500 ms:** base {}; head {}: {}.",
            meta.passes,
            each(&slow[0]),
            each(&slow[1]),
            verdict_words(&slow[0], &slow[1])
        );
    }
    if !sums[0].is_empty() && !sums[1].is_empty() {
        let _ = writeln!(
            out,
            "**Pass {}, sum of creation times:** base {}; head {} ({} by the medians).\n",
            meta.passes,
            timed(&sums[0]),
            timed(&sums[1]),
            change(&sums[0], &sums[1])
        );
    }

    for i in 0..meta.passes {
        let _ = writeln!(out, "#### {}\n", pass_title(i));
        pass_table(
            &mut out,
            &[
                ("base".to_owned(), pass_stats(&base.runs, i)),
                ("head".to_owned(), pass_stats(&head.runs, i)),
            ],
        );
        out.push('\n');
        if i > 0 {
            let _ = writeln!(out, "By static samplers (each repeat):\n");
            sampler_table(
                &mut out,
                &[
                    ("base".to_owned(), buckets(&base.runs, i)),
                    ("head".to_owned(), buckets(&head.runs, i)),
                ],
            );
            out.push('\n');
        }
    }

    if let Some(cross) = cross {
        let _ = writeln!(
            out,
            "#### Cross-store: base writes the blobs, head creates from them\n\n\
             The upgrade: a player's store from base, then head's starts.\n"
        );
        let columns: Vec<(String, Vec<PassStats>)> = (0..meta.passes)
            .map(|i| {
                let who = if i == 0 { "base writes" } else { "head" };
                (format!("pass {} ({who})", i + 1), pass_stats(cross, i))
            })
            .collect();
        pass_table(&mut out, &columns);
        out.push('\n');
        let _ = writeln!(out, "Head's passes by static samplers (each repeat):\n");
        let columns: Vec<(String, Buckets)> = (1..meta.passes)
            .map(|i| (format!("pass {}", i + 1), buckets(cross, i)))
            .collect();
        sampler_table(&mut out, &columns);
        out.push('\n');
    }

    let _ = writeln!(
        out,
        "Times are each creation's own (`HostPipeline::new`: root signature, blob read and the \
         driver's call); a list of numbers is each repeat's, a time the median of the repeats \
         with their range. Base: {}; head: {}. Runs {}, all {}.",
        meta.builds[0],
        meta.builds[1],
        fmt_duration(meta.runs_wall_us),
        fmt_duration(meta.total_wall_us)
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::{Adapter, Creation};

    fn pass(times_ms: &[(u64, u32)], without_blob: u64) -> PassOutput {
        PassOutput {
            listed: 900,
            matching: 500,
            adapter: Some(Adapter {
                vendor: "10de".into(),
                device: "1234".into(),
                name: "Some GPU".into(),
            }),
            creations: times_ms
                .iter()
                .enumerate()
                .map(|(i, &(ms, samplers))| Creation {
                    us: ms * 1000,
                    ok: true,
                    compute: i % 2 == 0,
                    samplers,
                    key: format!("{i:032x}"),
                })
                .collect(),
            loaded_with_blob: times_ms.len() as u64 - without_blob,
            made_without_blob: without_blob,
            wall_us: 2_000_000,
            writes_left: 0,
        }
    }

    /// A side whose pass 2 has `slow` creations of 900 ms with 6 samplers, per repeat.
    fn side(label: &str, slow: &[usize]) -> Side {
        Side {
            label: label.into(),
            runs: slow
                .iter()
                .map(|&n| {
                    let first = pass(&[(800, 6), (900, 6), (2, 0), (3, 0)], 4);
                    let mut second: Vec<(u64, u32)> = vec![(1, 0), (2, 0)];
                    second.extend((0..2).map(|i| (if i < n { 900 } else { 2 }, 6)));
                    Run {
                        passes: vec![first, pass(&second, 0)],
                    }
                })
                .collect(),
        }
    }

    fn meta() -> Meta {
        Meta {
            count: 400,
            kind: Kind::Both,
            threads: 8,
            passes: 2,
            repeats: 3,
            driver_cache: DriverCache::Off,
            shader_replace: false,
            runner: "Wine, with vkd3d-proton and DXVK's dxgi from Proton-X".into(),
            same_revision: false,
            builds: ["built in 5 min 00 s".into(), "from the cache".into()],
            runs_wall_us: 90_000_000,
            total_wall_us: 400_000_000,
        }
    }

    #[test]
    fn the_headline_is_the_last_pass_slow_creations_per_repeat() {
        let r = render(
            &meta(),
            &side("old", &[2, 2, 2]),
            &side("new", &[0, 0, 0]),
            None,
        );
        assert!(r.starts_with("### pipeline-ab: `old` -> `new`\n"), "{r}");
        assert!(
            r.contains("**Pass 2, creations over 500 ms:** base 2, 2, 2; head 0, 0, 0: lower in every repeat."),
            "{r}"
        );
        assert!(r.contains("| over 500 ms | 2, 2, 2 | 0, 0, 0 |"), "{r}");
        assert!(r.contains("#### Pass 1: compiles and writes the blobs"));
        assert!(r.contains("#### Pass 2: creates from the blobs"));
        assert!(r.contains("Adapter: Some GPU (10de:1234)."), "{r}");
        assert!(!r.contains("A/A"));
        assert!(!r.contains("Warning"), "{r}");
    }

    #[test]
    fn times_are_given_as_a_change_not_judged() {
        assert_eq!(change(&[1_000_000, 1_100_000], &[1_050_000]), "+0.0%");
        assert_eq!(change(&[2_000], &[1_500]), "-25.0%");
        assert_eq!(change(&[1_000], &[1_234]), "+23.4%");
        assert_eq!(change(&[0], &[5]), "-");
        let r = render(
            &meta(),
            &side("a", &[0, 0, 0]),
            &side("b", &[0, 0, 0]),
            None,
        );
        let line = r
            .lines()
            .find(|l| l.contains("sum of creation times"))
            .unwrap();
        assert!(line.ends_with("(+0.0% by the medians)."), "{line}");
    }

    #[test]
    fn one_repeat_is_not_judged() {
        let r = render(&meta(), &side("a", &[2]), &side("b", &[0]), None);
        assert!(
            r.contains("base 2; head 0: one repeat, no spread to judge by."),
            "{r}"
        );
        assert!(r.contains("3 repeats per side"), "{r}");
    }

    #[test]
    fn a_coin_flip_is_within_the_spread() {
        let r = render(
            &meta(),
            &side("a", &[0, 2, 0]),
            &side("b", &[2, 2, 2]),
            None,
        );
        assert!(
            r.contains("base 0, 2, 0; head 2, 2, 2: within the repeats' spread."),
            "{r}"
        );
    }

    #[test]
    fn slow_creations_are_split_by_static_samplers() {
        let r = render(
            &meta(),
            &side("a", &[2, 2, 2]),
            &side("b", &[0, 1, 0]),
            None,
        );
        assert!(
            r.contains("| static samplers | pipelines | base over 100 ms | base over 500 ms | head over 100 ms | head over 500 ms |"),
            "{r}"
        );
        assert!(
            r.contains("| 0 | 2 | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 |"),
            "{r}"
        );
        assert!(
            r.contains("| 6 | 2 | 2, 2, 2 | 2, 2, 2 | 0, 1, 0 | 0, 1, 0 |"),
            "{r}"
        );
    }

    #[test]
    fn times_show_the_median_and_range_of_the_repeats() {
        assert_eq!(timed(&[1_000, 3_000, 2_000]), "2.0 ms (1.0 ms - 3.0 ms)");
        assert_eq!(timed(&[1_500, 1_500]), "1.5 ms");
        assert_eq!(timed(&[]), "-");
        assert_eq!(fmt_duration(999), "999 us");
        assert_eq!(fmt_duration(78_600_000), "1 min 18 s");
        assert_eq!(fmt_duration(5_520_000), "5.5 s");
    }

    #[test]
    fn an_aa_run_says_so() {
        let mut m = meta();
        m.same_revision = true;
        let r = render(&m, &side("x", &[0, 0, 0]), &side("x", &[0, 0, 0]), None);
        assert!(r.contains("A/A: both sides are the same commit"), "{r}");
        assert!(r.contains("within the repeats' spread"), "{r}");
    }

    #[test]
    fn what_makes_the_numbers_doubtful_is_said_first() {
        let base = side("a", &[0]);
        let mut head = side("b", &[0]);
        // Wine's own dxgi, a pass 2 that missed the store, and blobs left unwritten.
        head.runs[0].passes[1].adapter.as_mut().unwrap().vendor = "0000".into();
        head.runs[0].passes[1].made_without_blob = 3;
        head.runs[0].passes[0].writes_left = 5;
        head.runs[0].passes[0].creations[0].key = "other".into();
        let mut m = meta();
        m.repeats = 1;
        m.driver_cache = DriverCache::Private;
        let r = render(&m, &base, &head, None);
        for said in [
            "different adapters",
            "vendor 0000",
            "picked different pipelines from the lists (1 only base's, 1 only head's)",
            "made pipelines without a blob",
            "blob writes still queued",
            "driver's disk cache was on",
        ] {
            assert!(r.contains(said), "no {said:?} in {r}");
        }
        let positive = render(&meta(), &side("a", &[0]), &side("b", &[0]), None);
        assert!(!positive.contains("Warning"), "{positive}");
    }

    #[test]
    fn the_cross_store_has_a_column_per_pass() {
        let mut m = meta();
        m.passes = 3;
        let cross = vec![Run {
            passes: vec![
                pass(&[(800, 6), (2, 0)], 2),
                pass(&[(900, 6), (2, 0)], 0),
                pass(&[(1, 6), (2, 0)], 0),
            ],
        }];
        let mut base = side("a", &[0]);
        let mut head = side("b", &[0]);
        for s in [&mut base, &mut head] {
            let again = s.runs[0].passes[1].clone();
            s.runs[0].passes.push(again);
        }
        let r = render(&m, &base, &head, Some(&cross));
        assert!(r.contains("#### Cross-store: base writes the blobs, head creates from them"));
        assert!(
            r.contains("| | pass 1 (base writes) | pass 2 (head) | pass 3 (head) |"),
            "{r}"
        );
        assert!(r.contains("| over 500 ms | 1 | 1 | 0 |"), "{r}");
        assert!(
            r.contains("| static samplers | pipelines | pass 2 over 100 ms"),
            "{r}"
        );
    }

    #[test]
    fn the_last_pass_is_what_fails_a_bisect() {
        assert_eq!(slow_in_last_pass(&side("x", &[2, 0, 1]), 2), [2, 0, 1]);
    }
}
