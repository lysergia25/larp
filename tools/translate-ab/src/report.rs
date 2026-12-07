//! The comparison of two sides and its markdown.

use std::collections::BTreeMap;

use crate::cache::Pass;
use crate::listing::{Key, Output, Times};
use crate::plan::Selection;

/// One timed run of the programs picked to be timed again.
#[derive(Debug, Clone, Default)]
pub struct RunData {
    pub times: BTreeMap<Key, Times>,
}

/// Everything measured of one revision.
#[derive(Debug)]
pub struct Side {
    pub rev: String,
    /// The full pass: what it emitted, and each program's time in that one run.
    pub pass: Pass,
    /// The pass came from the cache, from a run of an earlier day.
    pub cached: bool,
    /// The timed runs of the selected programs only.
    pub runs: Vec<RunData>,
}

#[derive(Debug, Clone)]
pub struct Meta {
    pub host: String,
    pub jobs: Option<usize>,
    pub seed: u64,
    /// Worker threads of the timed runs.
    pub bench_jobs: usize,
    /// The changed programs were timed again (`--time`).
    pub time: bool,
    /// The tool's own wall time, and the part of it spent on the timed runs.
    pub total_wall_us: u64,
    pub timed_wall_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spread {
    pub median: u64,
    pub min: u64,
    pub max: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Faster,
    Slower,
    WithinSpread,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    pub key: Key,
    pub base: Output,
    pub head: Output,
}

/// A program one side emits and the other does not.
#[derive(Debug, PartialEq, Eq)]
pub struct Lost {
    pub key: Key,
    /// Why the side that does not emit it stopped.
    pub reason: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TimeChange {
    pub key: Key,
    pub base_us: u64,
    pub head_us: u64,
}

/// How far timing of the same work moves between the runs: the sample's programs, whose output
/// is the same on both sides.
#[derive(Debug, PartialEq, Eq)]
pub struct Noise {
    pub programs: usize,
    /// Change in the sum of the programs' median times, tenths of a percent.
    pub sum_tenths: i64,
    /// Of the programs' own changes, in absolute tenths of a percent.
    pub median_abs_tenths: i64,
    pub p90_abs_tenths: i64,
}

/// Programs listed in each table of changes.
const TOP_TIMES: usize = 10;
const TOP_CHANGES: usize = 20;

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

/// The change from `base` to `head` in tenths of a percent, rounded to nearest.
pub fn pct_tenths(base: u64, head: u64) -> i64 {
    if base == 0 {
        return 0;
    }
    let d = (i128::from(head) - i128::from(base)) * 1000;
    let half = i128::from(base) / 2;
    let rounded = if d < 0 { d - half } else { d + half };
    (rounded / i128::from(base)) as i64
}

pub fn verdict(base: Spread, head: Spread) -> Verdict {
    if head.max < base.min {
        Verdict::Faster
    } else if head.min > base.max {
        Verdict::Slower
    } else {
        Verdict::WithinSpread
    }
}

/// Whether the head's median exceeds the base's by more than `threshold_tenths` tenths of a percent.
pub fn slower_than(base: Spread, head: Spread, threshold_tenths: i64) -> bool {
    pct_tenths(base.median, head.median) > threshold_tenths
}

pub fn fmt_duration(us: u64) -> String {
    match us {
        0..1_000 => format!("{us} us"),
        1_000..1_000_000 => format!("{}.{} ms", us / 1_000, us % 1_000 / 100),
        1_000_000..60_000_000 => format!("{}.{:02} s", us / 1_000_000, us % 1_000_000 / 10_000),
        _ => format!(
            "{} min {:02} s",
            us / 60_000_000,
            us % 60_000_000 / 1_000_000
        ),
    }
}

fn sign(negative: bool) -> char {
    if negative { '-' } else { '+' }
}

pub fn fmt_pct(tenths: i64) -> String {
    format!(
        "{}{}.{}%",
        sign(tenths < 0),
        tenths.abs() / 10,
        tenths.abs() % 10
    )
}

fn fmt_signed_duration(base: u64, head: u64) -> String {
    format!("{}{}", sign(head < base), fmt_duration(head.abs_diff(base)))
}

fn fmt_signed_bytes(base: u64, head: u64) -> String {
    format!("{}{} B", sign(head < base), head.abs_diff(base))
}

/// The programs of `keys` that every timed run of both sides has a time for.
pub fn timed_in_every_run(base: &Side, head: &Side, keys: &[Key]) -> Vec<Key> {
    if base.runs.is_empty() || head.runs.is_empty() {
        return Vec::new();
    }
    let runs: Vec<&RunData> = base.runs.iter().chain(&head.runs).collect();
    keys.iter()
        .filter(|k| runs.iter().all(|r| r.times.contains_key(*k)))
        .cloned()
        .collect()
}

/// Per timed run, the sum of the times of `keys`.
fn run_sums(side: &Side, keys: &[Key]) -> Vec<u64> {
    side.runs
        .iter()
        .map(|r| {
            keys.iter()
                .filter_map(|k| r.times.get(k))
                .map(|t| t.translate_us)
                .sum()
        })
        .collect()
}

/// The spread of the per-run sums of the translation times of `keys`, base and head.
pub fn set_totals(base: &Side, head: &Side, keys: &[Key]) -> (Option<Spread>, Option<Spread>) {
    if keys.is_empty() {
        return (None, None);
    }
    (spread(&run_sums(base, keys)), spread(&run_sums(head, keys)))
}

/// Each program's median translation time over the timed runs.
fn medians(side: &Side, keys: &[Key]) -> BTreeMap<Key, u64> {
    keys.iter()
        .filter_map(|k| {
            let v: Vec<u64> = side
                .runs
                .iter()
                .filter_map(|r| r.times.get(k))
                .map(|t| t.translate_us)
                .collect();
            Some((k.clone(), spread(&v)?.median))
        })
        .collect()
}

/// The change of each of `keys`, the largest first.
fn time_changes(base: &Side, head: &Side, keys: &[Key]) -> Vec<TimeChange> {
    let (b, h) = (medians(base, keys), medians(head, keys));
    let mut all: Vec<TimeChange> = b
        .into_iter()
        .filter_map(|(key, base_us)| {
            let head_us = *h.get(&key)?;
            Some(TimeChange {
                key,
                base_us,
                head_us,
            })
        })
        .collect();
    all.sort_by(|a, b| {
        b.base_us
            .abs_diff(b.head_us)
            .cmp(&a.base_us.abs_diff(a.head_us))
            .then_with(|| a.key.cmp(&b.key))
    });
    all
}

/// How much the sample moved: `None` without a sample that was timed.
pub fn noise(base: &Side, head: &Side, sample: &[Key]) -> Option<Noise> {
    let changes = time_changes(base, head, &timed_in_every_run(base, head, sample));
    if changes.is_empty() {
        return None;
    }
    let mut abs: Vec<u64> = changes
        .iter()
        .map(|c| pct_tenths(c.base_us, c.head_us).unsigned_abs())
        .collect();
    abs.sort_unstable();
    let (b, h) = changes
        .iter()
        .fold((0, 0), |(b, h), c| (b + c.base_us, h + c.head_us));
    // The 90th percentile, nearest rank.
    let rank = (abs.len() * 9).div_ceil(10).max(1) - 1;
    Some(Noise {
        programs: changes.len(),
        sum_tenths: pct_tenths(b, h),
        median_abs_tenths: abs[abs.len() / 2] as i64,
        p90_abs_tenths: abs[rank] as i64,
    })
}

/// The programs `--fail-if-slower` judges: the affected ones and the sample, as timed in every
/// run, and the spread of their per-run sums.
pub fn judged(base: &Side, head: &Side, selection: &Selection) -> (Option<Spread>, Option<Spread>) {
    set_totals(
        base,
        head,
        &timed_in_every_run(base, head, &selection.all()),
    )
}

#[derive(Debug)]
pub struct Comparison {
    pub both_emitted: usize,
    pub changed: Vec<Change>,
    pub new_failures: Vec<Lost>,
    pub fixed: Vec<Lost>,
}

pub fn compare(base: &Side, head: &Side) -> Comparison {
    let (bo, ho) = (&base.pass.listing.outputs, &head.pass.listing.outputs);
    let mut changed = Vec::new();
    let mut both_emitted = 0;
    for (key, b) in bo {
        if let Some(h) = ho.get(key) {
            both_emitted += 1;
            if b != h {
                changed.push(Change {
                    key: key.clone(),
                    base: *b,
                    head: *h,
                });
            }
        }
    }
    changed.sort_by(|a, b| {
        b.base
            .size
            .abs_diff(b.head.size)
            .cmp(&a.base.size.abs_diff(a.head.size))
            .then_with(|| a.key.cmp(&b.key))
    });
    let lost = |from: &Side, to: &Side| -> Vec<Lost> {
        from.pass
            .listing
            .outputs
            .keys()
            .filter(|k| !to.pass.listing.outputs.contains_key(*k))
            .map(|k| Lost {
                key: k.clone(),
                reason: to.pass.listing.reasons.get(k).cloned(),
            })
            .collect()
    };
    Comparison {
        both_emitted,
        changed,
        new_failures: lost(base, head),
        fixed: lost(head, base),
    }
}

fn plural(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

fn sum_translate(pass: &Pass) -> u64 {
    pass.listing.times.values().map(|t| t.translate_us).sum()
}

/// A totals row pair: `what`, base, head, change.
fn row(out: &mut String, what: &str, base: Option<Spread>, head: Option<Spread>) {
    let (Some(b), Some(h)) = (base, head) else {
        return;
    };
    let range = |s: Spread| format!("{} - {}", fmt_duration(s.min), fmt_duration(s.max));
    out.push_str(&format!(
        "| {what} (median) | {} | {} | {} |\n",
        fmt_duration(b.median),
        fmt_duration(h.median),
        fmt_pct(pct_tenths(b.median, h.median))
    ));
    out.push_str(&format!(
        "| {what} (min - max) | {} | {} | |\n",
        range(b),
        range(h)
    ));
}

fn lost_table(out: &mut String, lost: &[Lost], name: &dyn Fn(&str) -> String) {
    if lost.is_empty() {
        return;
    }
    out.push_str("\n| program | reason |\n|---|---|\n");
    for l in lost.iter().take(TOP_CHANGES) {
        out.push_str(&format!(
            "| `{}` | {} |\n",
            name(&l.key),
            l.reason.as_deref().unwrap_or("(no reason listed)")
        ));
    }
    if lost.len() > TOP_CHANGES {
        out.push_str(&format!(
            "\n({} more not shown)\n",
            lost.len() - TOP_CHANGES
        ));
    }
}

fn unsigned(tenths: i64) -> String {
    fmt_pct(tenths).trim_start_matches('+').to_owned()
}

fn timing_section(
    out: &mut String,
    meta: &Meta,
    base: &Side,
    head: &Side,
    sel: &Selection,
    name: &dyn Fn(&str) -> String,
) {
    out.push_str("\n#### Timing of the programs picked\n\n");
    out.push_str(&format!(
        "{} with other output and {} unchanged ones sampled (seed {}); {} timed runs of each \
         side, alternating.",
        plural(sel.changed.len(), "program"),
        sel.sample.len(),
        meta.seed,
        base.runs.len(),
    ));
    if sel.left_out > 0 {
        out.push_str(&format!(
            " {} more changed programs were left out (--max-timed).",
            sel.left_out
        ));
    }
    out.push('\n');
    if base.runs.is_empty() || head.runs.is_empty() || sel.all().is_empty() {
        out.push_str("\nnothing was timed again.\n");
        return;
    }
    let affected = timed_in_every_run(base, head, &sel.changed);
    let sample = timed_in_every_run(base, head, &sel.sample);
    out.push_str("\n| translation time | base | head | change |\n|---|---|---|---|\n");
    let (b, h) = set_totals(base, head, &affected);
    row(
        out,
        &format!("changed, {}", plural(affected.len(), "program")),
        b,
        h,
    );
    let (b, h) = set_totals(base, head, &sample);
    row(
        out,
        &format!("sample, {}", plural(sample.len(), "program")),
        b,
        h,
    );
    let (jb, jh) = judged(base, head, sel);
    row(out, "both, as --fail-if-slower judges", jb, jh);
    if let (Some(b), Some(h)) = (jb, jh) {
        out.push_str(&format!(
            "\nboth: {}\n",
            match verdict(b, h) {
                Verdict::Faster => "head is faster than every base run",
                Verdict::Slower => "head is slower than every base run",
                Verdict::WithinSpread => "base and head overlap (within run-to-run spread)",
            }
        ));
    }
    let n = noise(base, head, &sel.sample);
    out.push_str("\n#### Noise\n\n");
    match &n {
        Some(n) => out.push_str(&format!(
            "The {} sampled programs emit the same bytes on both sides, so their change is noise: \
             together {}, each program's own change {} at the median and {} at the 90th \
             percentile (absolute). A program's change within that is not one.\n",
            n.programs,
            fmt_pct(n.sum_tenths),
            unsigned(n.median_abs_tenths),
            unsigned(n.p90_abs_tenths),
        )),
        None => out.push_str("no sample was timed, so there is no noise estimate.\n"),
    }
    let rows: Vec<TimeChange> = time_changes(base, head, &affected)
        .into_iter()
        .filter(|c| c.base_us != c.head_us)
        .take(TOP_TIMES)
        .collect();
    out.push_str(&format!(
        "\n#### Largest changes in translation time of the affected programs (median over runs; \
         up to {TOP_TIMES})\n\n"
    ));
    if rows.is_empty() {
        out.push_str("none\n");
        return;
    }
    out.push_str("| program | base | head | change |\n|---|---|---|---|\n");
    for r in &rows {
        let tenths = pct_tenths(r.base_us, r.head_us);
        let within = n.as_ref().is_some_and(|n| tenths.abs() <= n.p90_abs_tenths);
        out.push_str(&format!(
            "| `{}` | {} | {} | {} ({}{}) |\n",
            name(&r.key),
            fmt_duration(r.base_us),
            fmt_duration(r.head_us),
            fmt_signed_duration(r.base_us, r.head_us),
            fmt_pct(tenths),
            if within { ", within noise" } else { "" }
        ));
    }
}

pub fn render(meta: &Meta, base: &Side, head: &Side, sel: &Selection) -> String {
    let c = compare(base, head);
    let name = |k: &str| -> String {
        let (h, b) = (&head.pass.listing.names, &base.pass.listing.names);
        h.get(k)
            .or_else(|| b.get(k))
            .cloned()
            .unwrap_or_else(|| k.to_owned())
    };
    let mut out = format!("### translate-ab: `{}` -> `{}`\n\n", base.rev, head.rev);
    let jobs = meta.jobs.map_or("default".to_owned(), |j| j.to_string());
    out.push_str(&format!(
        "host: {}; jobs: {jobs}; took {}\n\n",
        meta.host,
        fmt_duration(meta.total_wall_us),
    ));
    if meta.time {
        out.push_str(&format!(
            "timed again: {} on {} threads\n\n",
            fmt_duration(meta.timed_wall_us),
            meta.bench_jobs
        ));
    }
    out.push_str("#### Full passes\n\n| | base | head |\n|---|---|---|\n");
    let wall = |s: &Side| {
        format!(
            "{}{}",
            fmt_duration(s.pass.wall_us),
            if s.cached { " (cached)" } else { "" }
        )
    };
    out.push_str(&format!("| wall | {} | {} |\n", wall(base), wall(head)));
    let have_times = !base.pass.listing.times.is_empty() && !head.pass.listing.times.is_empty();
    if have_times {
        out.push_str(&format!(
            "| sum of the programs' translation times | {} | {} |\n",
            fmt_duration(sum_translate(&base.pass)),
            fmt_duration(sum_translate(&head.pass)),
        ));
    }
    if let (Some(b), Some(h)) = (base.pass.listing.counts, head.pass.listing.counts) {
        out.push_str(&format!(
            "| programs translated | {} of {} | {} of {} |\n",
            b.translated, b.programs, h.translated, h.programs
        ));
    }
    if !have_times {
        out.push_str(
            "\nper-program times are unavailable: a larp.exe prints them (and the hash of what \
             it emits) only with the translate-ab change, so nothing is picked to time.\n",
        );
    }
    out.push_str(&format!(
        "\n#### Output changes\n\n{} of {} programs emitted by both changed",
        c.changed.len(),
        c.both_emitted
    ));
    if c.changed.is_empty() {
        out.push_str(": none\n");
    } else {
        let shown = c.changed.len().min(TOP_CHANGES);
        out.push_str(&format!(
            " (showing {} {shown} by size change)\n\n| program | base | head | change |\n|---|---|---|---|\n",
            if c.changed.len() > shown { "the largest" } else { "all" }
        ));
        for ch in c.changed.iter().take(shown) {
            out.push_str(&format!(
                "| `{}` | {} B | {} B | {} |\n",
                name(&ch.key),
                ch.base.size,
                ch.head.size,
                fmt_signed_bytes(ch.base.size, ch.head.size)
            ));
        }
    }
    out.push_str("\n#### Translation failures and fixes\n\n");
    out.push_str(&format!(
        "{} head cannot translate (base can)\n",
        plural(c.new_failures.len(), "program")
    ));
    lost_table(&mut out, &c.new_failures, &name);
    out.push_str(&format!(
        "\n{} head translates and base cannot\n",
        plural(c.fixed.len(), "program")
    ));
    lost_table(&mut out, &c.fixed, &name);
    if meta.time && have_times {
        timing_section(&mut out, meta, base, head, sel, &name);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::{Counts, Listing};

    fn out(size: u64, digest: u64) -> Output {
        Output { size, digest }
    }

    fn run(t: &[(&str, u64)]) -> RunData {
        RunData {
            times: t
                .iter()
                .map(|&(k, us)| {
                    (
                        k.to_owned(),
                        Times {
                            translate_us: us,
                            pipeline_us: 0,
                        },
                    )
                })
                .collect(),
        }
    }

    fn meta() -> Meta {
        Meta {
            host: "nvidia".into(),
            jobs: None,
            seed: 1,
            bench_jobs: 4,
            time: true,
            total_wall_us: 125_000_000,
            timed_wall_us: 5_000_000,
        }
    }

    /// A side: its pass's programs `(key, pass time, output)` and its timed runs.
    fn side(rev: &str, programs: &[(&str, u64, Output)], runs: Vec<RunData>, cached: bool) -> Side {
        let mut l = Listing::default();
        for &(k, us, o) in programs {
            l.times.insert(
                k.to_owned(),
                Times {
                    translate_us: us,
                    pipeline_us: 0,
                },
            );
            l.outputs.insert(k.to_owned(), o);
            l.names.insert(k.to_owned(), format!("name {k}"));
        }
        l.counts = Some(Counts {
            translated: programs.len() as u64,
            programs: programs.len() as u64 + 1,
        });
        Side {
            rev: rev.into(),
            pass: Pass {
                wall_us: 600_000_000,
                listing: l,
            },
            cached,
            runs,
        }
    }

    fn sp(median: u64, min: u64, max: u64) -> Spread {
        Spread { median, min, max }
    }

    #[test]
    fn spread_has_median_and_range() {
        assert_eq!(spread(&[]), None);
        assert_eq!(spread(&[3, 1, 2]), Some(sp(2, 1, 3)));
        assert_eq!(spread(&[40, 10, 30, 20]), Some(sp(25, 10, 40)));
        assert_eq!(spread(&[7]), Some(sp(7, 7, 7)));
    }

    #[test]
    fn percent_changes_in_tenths_round_to_nearest() {
        assert_eq!(pct_tenths(100, 110), 100);
        assert_eq!(pct_tenths(100, 90), -100);
        assert_eq!(pct_tenths(3, 4), 333);
        assert_eq!(pct_tenths(100, 100), 0);
        assert_eq!(pct_tenths(0, 5), 0);
    }

    #[test]
    fn durations_read_in_the_unit_that_fits() {
        assert_eq!(fmt_duration(999), "999 us");
        assert_eq!(fmt_duration(1500), "1.5 ms");
        assert_eq!(fmt_duration(41_230_000), "41.23 s");
        assert_eq!(fmt_duration(1_000_000), "1.00 s");
        assert_eq!(fmt_duration(125_000_000), "2 min 05 s");
    }

    #[test]
    fn the_verdict_needs_disjoint_ranges() {
        assert_eq!(verdict(sp(15, 10, 20), sp(35, 30, 40)), Verdict::Slower);
        assert_eq!(verdict(sp(15, 10, 20), sp(3, 1, 5)), Verdict::Faster);
        assert_eq!(
            verdict(sp(15, 10, 20), sp(18, 12, 30)),
            Verdict::WithinSpread
        );
    }

    #[test]
    fn slower_than_is_strictly_above_the_threshold() {
        let base = sp(100, 100, 100);
        assert!(slower_than(base, sp(111, 111, 111), 100));
        assert!(!slower_than(base, sp(110, 110, 110), 100));
        assert!(!slower_than(base, sp(50, 50, 50), 100));
    }

    /// Programs: a unchanged, b and c changed, d only in base, e only in head, s unchanged; timed
    /// runs of `b` (affected, slower in head), `a` and `s` (the sample).
    fn two_sides() -> (Side, Side, Selection) {
        let mut base = side(
            "v1",
            &[
                ("a", 5000, out(10, 1)),
                ("b", 5000, out(20, 2)),
                ("c", 5000, out(30, 3)),
                ("d", 5000, out(5, 5)),
                ("s", 5000, out(7, 7)),
            ],
            vec![
                run(&[("a", 1000), ("b", 1000), ("s", 2000)]),
                run(&[("a", 1100), ("b", 1000), ("s", 2100)]),
                run(&[("a", 900), ("b", 1000), ("s", 1900)]),
            ],
            true,
        );
        let mut head = side(
            "v2",
            &[
                ("a", 5000, out(10, 1)),
                ("b", 5000, out(22, 9)),
                ("c", 5000, out(30, 7)),
                ("e", 5000, out(4, 4)),
                ("s", 5000, out(7, 7)),
            ],
            vec![
                run(&[("a", 1000), ("b", 5000), ("s", 2000)]),
                run(&[("a", 1100), ("b", 5000), ("s", 2200)]),
                run(&[("a", 900), ("b", 5000), ("s", 1800)]),
            ],
            false,
        );
        base.pass.listing.reasons.insert("e".into(), "no".into());
        head.pass
            .listing
            .reasons
            .insert("d".into(), "emit: boom".into());
        let sel = Selection {
            changed: vec!["b".into(), "c".into()],
            sample: vec!["a".into(), "s".into()],
            ..Selection::default()
        };
        (base, head, sel)
    }

    #[test]
    fn output_changes_are_found_by_digest_and_ordered_by_size_change() {
        let (base, head, _) = two_sides();
        let c = compare(&base, &head);
        assert_eq!(c.both_emitted, 4);
        let keys: Vec<_> = c.changed.iter().map(|x| x.key.as_str()).collect();
        // b grew by 2 bytes; c changed at the same size; a and s are unchanged (positive control).
        assert_eq!(keys, ["b", "c"]);
        assert_eq!(c.changed[0].base, out(20, 2));
        assert_eq!(c.changed[0].head, out(22, 9));
    }

    #[test]
    fn programs_one_side_cannot_emit_are_failures_or_fixes() {
        let (base, head, _) = two_sides();
        let c = compare(&base, &head);
        assert_eq!(
            c.new_failures,
            [Lost {
                key: "d".into(),
                reason: Some("emit: boom".into())
            }]
        );
        assert_eq!(
            c.fixed,
            [Lost {
                key: "e".into(),
                reason: Some("no".into())
            }]
        );
    }

    #[test]
    fn only_programs_timed_in_every_run_count() {
        let (base, mut head, sel) = two_sides();
        head.runs[1].times.remove("s");
        let keys = timed_in_every_run(&base, &head, &sel.all());
        assert_eq!(keys, ["b", "a"].map(String::from));
        // Without runs there is nothing timed.
        head.runs.clear();
        assert!(timed_in_every_run(&base, &head, &sel.all()).is_empty());
    }

    #[test]
    fn totals_are_the_spread_of_per_run_sums() {
        let (base, head, sel) = two_sides();
        let keys = timed_in_every_run(&base, &head, &sel.changed);
        let (b, h) = set_totals(&base, &head, &keys);
        assert_eq!(b, Some(sp(1000, 1000, 1000)));
        assert_eq!(h, Some(sp(5000, 5000, 5000)));
        // The judged set is the affected programs and the sample: b + a + s per run.
        let (jb, jh) = judged(&base, &head, &sel);
        assert_eq!(jb, Some(sp(4000, 3800, 4200)));
        assert_eq!(jh, Some(sp(8000, 7700, 8300)));
        assert_eq!(set_totals(&base, &head, &[]), (None, None));
    }

    #[test]
    fn the_noise_of_a_sample_is_how_far_unchanged_programs_moved() {
        let (base, head, sel) = two_sides();
        // a: median 1000 -> 1000; s: 2000 -> 2000: the medians hide the spread of the runs.
        assert_eq!(
            noise(&base, &head, &sel.sample),
            Some(Noise {
                programs: 2,
                sum_tenths: 0,
                median_abs_tenths: 0,
                p90_abs_tenths: 0
            })
        );
        // `s` 10% slower in head: noise, not a change.
        let (base, mut head, sel) = two_sides();
        for r in &mut head.runs {
            r.times.get_mut("s").unwrap().translate_us = 2200;
        }
        let n = noise(&base, &head, &sel.sample).unwrap();
        assert_eq!(n.programs, 2);
        assert_eq!(n.sum_tenths, pct_tenths(3000, 3200));
        assert_eq!(n.p90_abs_tenths, 100);
        assert_eq!(n.median_abs_tenths, 100);
        assert_eq!(noise(&base, &head, &[]), None);
    }

    #[test]
    fn the_p90_is_the_nearest_rank() {
        // Ten programs moving 1% .. 10%: the 90th percentile is the ninth, 9%.
        let keys: Vec<String> = (1..=10).map(|i| format!("p{i}")).collect();
        let b: Vec<(&str, u64)> = keys.iter().map(|k| (k.as_str(), 1000)).collect();
        let h: Vec<(&str, u64)> = keys
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_str(), 1000 + 10 * (i as u64 + 1)))
            .collect();
        let base = side("a", &[], vec![run(&b)], false);
        let head = side("b", &[], vec![run(&h)], false);
        let n = noise(&base, &head, &keys).unwrap();
        assert_eq!(
            (n.programs, n.p90_abs_tenths, n.median_abs_tenths),
            (10, 90, 60)
        );
    }

    #[test]
    fn the_report_gives_passes_changes_failures_and_timing() {
        let (base, head, sel) = two_sides();
        let md = render(&meta(), &base, &head, &sel);
        assert!(md.starts_with("### translate-ab: `v1` -> `v2`\n"), "{md}");
        assert!(md.contains("took 2 min 05 s\n"), "{md}");
        assert!(md.contains("timed again: 5.00 s on 4 threads"), "{md}");
        assert!(
            md.contains("| wall | 10 min 00 s (cached) | 10 min 00 s |"),
            "{md}"
        );
        assert!(
            md.contains("2 of 4 programs emitted by both changed"),
            "{md}"
        );
        assert!(md.contains("| `name b` | 20 B | 22 B | +2 B |"), "{md}");
        assert!(md.contains("| `name d` | emit: boom |"), "{md}");
        assert!(md.contains("1 program head cannot translate"), "{md}");
        assert!(
            md.contains("1 program head translates and base cannot"),
            "{md}"
        );
        assert!(
            md.contains("| changed, 1 program (median) | 1.0 ms | 5.0 ms | +400.0% |"),
            "{md}"
        );
        assert!(md.contains("| sample, 2 programs (median) |"), "{md}");
        assert!(
            md.contains(
                "| both, as --fail-if-slower judges (median) | 4.0 ms | 8.0 ms | +100.0% |"
            ),
            "{md}"
        );
        assert!(md.contains("head is slower than every base run"), "{md}");
        assert!(
            md.contains("| `name b` | 1.0 ms | 5.0 ms | +4.0 ms (+400.0%) |"),
            "{md}"
        );
        assert!(md.contains("#### Noise"), "{md}");
    }

    #[test]
    fn a_change_inside_the_noise_is_marked() {
        let (base, mut head, sel) = two_sides();
        // The sample moves 20% at most; b moves 5%, inside that.
        for r in &mut head.runs {
            r.times.get_mut("s").unwrap().translate_us = 2400;
            r.times.get_mut("b").unwrap().translate_us = 1050;
        }
        let md = render(&meta(), &base, &head, &sel);
        assert!(md.contains("(+5.0%, within noise)"), "{md}");
        // A change beyond the noise is not marked.
        let (base, head, sel) = two_sides();
        let md = render(&meta(), &base, &head, &sel);
        assert!(md.contains("(+400.0%) |"), "{md}");
        assert!(!md.contains("within noise)"), "{md}");
    }

    #[test]
    fn without_time_lines_nothing_is_timed() {
        let (mut base, head, sel) = two_sides();
        base.pass.listing.times.clear();
        let md = render(&meta(), &base, &head, &sel);
        assert!(md.contains("per-program times are unavailable"), "{md}");
        assert!(!md.contains("#### Noise"), "{md}");
        assert!(
            md.contains("2 of 4 programs emitted by both changed"),
            "{md}"
        );
    }

    #[test]
    fn without_time_the_report_compares_outputs_only() {
        let (base, head, sel) = two_sides();
        let mut m = meta();
        m.time = false;
        let md = render(&m, &base, &head, &sel);
        assert!(
            md.contains("2 of 4 programs emitted by both changed"),
            "{md}"
        );
        assert!(md.contains("| `name b` | 20 B | 22 B | +2 B |"), "{md}");
        assert!(!md.contains("Timing of the programs picked"), "{md}");
        assert!(!md.contains("#### Noise"), "{md}");
        assert!(!md.contains("timed again"), "{md}");
    }

    #[test]
    fn nothing_selected_says_nothing_was_timed() {
        let (mut base, mut head, _) = two_sides();
        base.runs.clear();
        head.runs.clear();
        let md = render(&meta(), &base, &head, &Selection::default());
        assert!(md.contains("nothing was timed again"), "{md}");
    }

    #[test]
    fn programs_left_out_of_the_timing_are_reported() {
        let (base, head, mut sel) = two_sides();
        sel.left_out = 7;
        let md = render(&meta(), &base, &head, &sel);
        assert!(md.contains("7 more changed programs were left out"), "{md}");
    }

    #[test]
    fn at_most_twenty_changed_programs_are_listed_but_all_are_counted() {
        let (mut base, mut head, sel) = two_sides();
        for i in 0..25 {
            let k = format!("p{i:02}");
            base.pass.listing.outputs.insert(k.clone(), out(100, 1));
            head.pass.listing.outputs.insert(k, out(100 + i, 2));
        }
        let md = render(&meta(), &base, &head, &sel);
        assert!(
            md.contains("27 of 29 programs emitted by both changed"),
            "{md}"
        );
        let section = md
            .split("\n#### ")
            .find(|s| s.starts_with("Output changes"))
            .unwrap();
        assert_eq!(
            section.lines().filter(|l| l.starts_with("| `")).count(),
            20,
            "{section}"
        );
        assert!(section.contains("largest 20"), "{section}");
    }

    #[test]
    fn identical_outputs_report_no_changes() {
        let (mut base, _, sel) = two_sides();
        base.pass.listing.outputs.retain(|k, _| k == "a");
        let same = side("v2", &[("a", 5000, out(10, 1))], base.runs.clone(), false);
        let md = render(&meta(), &base, &same, &sel);
        assert!(
            md.contains("0 of 1 programs emitted by both changed"),
            "{md}"
        );
        assert!(md.contains("none"), "{md}");
    }
}
