//! What a rule by hash or a replacement does to the title's programs, from the listings of the
//! audited revision and of its variants with rules deleted, and the verdict that follows.
//!
//! A rule applies to the programs whose key it names (`matches`) and to no other, which larp's
//! shader cache relies on too (`rules_for`). So a variant with many rules deleted, run on the
//! programs those rules match, shows each rule's effect, as long as no program has two rules
//! deleted in the same variant (`variants`).

use std::collections::{BTreeMap, BTreeSet};

use crate::command::Host;
use crate::listing::{Key, Listing, Output};

use super::inventory::{KeyKind, Purpose, Replacement, Rule, Table};

/// A program as a listing names it: the keys tables look it up by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// `#<hash>`'s 16 hex digits.
    pub container: String,
    /// `~<code>`'s 16 hex digits, when the program got that far.
    pub dxil: Option<String>,
    /// `<len>:<fnv>` of its GFX10 code, from its `code` line.
    pub gfx10: Option<String>,
}

/// Every program a listing names (translated, failed, or stopped before its code was read).
pub fn programs(l: &Listing) -> BTreeMap<Key, Program> {
    let keys = l
        .times
        .keys()
        .chain(l.reasons.keys())
        .chain(l.outputs.keys())
        .chain(l.codes.keys())
        .chain(l.rules.keys());
    let mut out = BTreeMap::new();
    for k in keys {
        if out.contains_key(k) {
            continue;
        }
        let token = |sign: char| {
            k.split_whitespace()
                .find_map(|t| t.strip_prefix(sign))
                .map(str::to_owned)
        };
        let Some(container) = token('#') else {
            continue;
        };
        out.insert(
            k.clone(),
            Program {
                container,
                dxil: token('~'),
                gfx10: l.codes.get(k).cloned(),
            },
        );
    }
    out
}

/// Whether the rule has the program's key, whatever the host.
pub fn has_key(rule: &Rule, p: &Program) -> bool {
    match rule.table.key_kind() {
        KeyKind::Container => p.container == rule.key,
        KeyKind::Dxil => p.dxil.as_deref() == Some(rule.key.as_str()),
        KeyKind::Gfx10 => p.gfx10.as_deref() == Some(rule.key.as_str()),
    }
}

/// Whether the rule applies to the program on the host: it has its key, and a `CODE` rule of
/// 32-lane hosts only is off on the others.
pub fn matches(rule: &Rule, p: &Program, host: Host) -> bool {
    has_key(rule, p) && !(rule.wave32_only && host == Host::Amd)
}

/// The variant each rule is deleted in, by the programs each matches: the first variant in which
/// no program it matches has another rule deleted. Rules that share no program share a variant.
pub fn variants(matched: &[BTreeSet<Key>]) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::with_capacity(matched.len());
    for (i, programs) in matched.iter().enumerate() {
        let taken: BTreeSet<usize> = (0..i)
            .filter(|&j| !matched[j].is_disjoint(programs))
            .map(|j| out[j])
            .collect();
        out.push((0..).find(|v| !taken.contains(v)).unwrap_or(0));
    }
    out
}

/// What a program came to in one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Emitted(Output),
    /// Stopped, and why.
    Failed(String),
    /// Not in the run.
    Absent,
}

pub fn state(l: &Listing, k: &str) -> State {
    if let Some(o) = l.outputs.get(k) {
        State::Emitted(*o)
    } else if let Some(r) = l.reasons.get(k) {
        State::Failed(r.clone())
    } else if l.times.contains_key(k) {
        State::Failed("stopped without a reason listed".to_owned())
    } else {
        State::Absent
    }
}

/// What deleting a rule did on one host, over the programs it matches there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEffect {
    pub host: Host,
    pub programs: usize,
    /// Emitted with the rule and without, but something else.
    pub changed: usize,
    /// The sum of the changed programs' size differences (without minus with), in bytes.
    pub bytes: i64,
    /// Emitted with the rule, not without: the program and why it stopped.
    pub gained: Vec<(Key, String)>,
    /// Stopped with the rule, emitted without.
    pub lost: usize,
    /// Stopped with and without (the reason with the rule, of the first).
    pub failing: Vec<(Key, String)>,
    /// Programs one of the two runs does not list: a fault of the audit, not of the rule.
    pub missing: usize,
}

/// The effect over the `matched` programs of `base` (with the rule) and `variant` (without).
pub fn effect(host: Host, base: &Listing, variant: &Listing, matched: &[Key]) -> HostEffect {
    let mut e = HostEffect {
        host,
        programs: matched.len(),
        changed: 0,
        bytes: 0,
        gained: Vec::new(),
        lost: 0,
        failing: Vec::new(),
        missing: 0,
    };
    for k in matched {
        match (state(base, k), state(variant, k)) {
            (State::Absent, _) | (_, State::Absent) => e.missing += 1,
            (State::Emitted(a), State::Emitted(b)) => {
                if a != b {
                    e.changed += 1;
                    e.bytes += b.size as i64 - a.size as i64;
                }
            }
            (State::Emitted(_), State::Failed(why)) => e.gained.push((k.clone(), why)),
            (State::Failed(_), State::Emitted(_)) => e.lost += 1,
            (State::Failed(why), State::Failed(_)) => e.failing.push((k.clone(), why)),
        }
    }
    e
}

/// What to do with a rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// No program of the archives scanned has its key.
    Dead,
    /// Deleting it changes no program's output or failure, on any host.
    Redundant,
    /// Deleting it makes a program fail: keep it.
    Needed,
    /// Deleting it changes what a program emits: a judgement by its purpose.
    Active(Purpose),
    /// A feature's entry (`SITES`), present: not retired by an audit of the translation.
    Keep,
}

impl Verdict {
    /// As the report writes it.
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Dead => "DEAD",
            Verdict::Redundant => "REDUNDANT",
            Verdict::Needed => "NEEDED-TO-TRANSLATE",
            Verdict::Active(Purpose::Enabling) => "ACTIVE (enabling)",
            Verdict::Active(Purpose::Driver) => "ACTIVE (needs device)",
            Verdict::Active(Purpose::Look) => "ACTIVE (look)",
            Verdict::Active(Purpose::Perf) => "ACTIVE (perf)",
            Verdict::Active(Purpose::Feature) => "ACTIVE (feature)",
            Verdict::Keep => "KEEP (feature)",
        }
    }
}

/// The verdict of a rule from whether its key is in the archive and its effect on each host.
pub fn verdict(rule: &Rule, in_archive: bool, effects: &[HostEffect]) -> Verdict {
    if !in_archive {
        Verdict::Dead
    } else if rule.table == Table::Sites {
        Verdict::Keep
    } else if effects.iter().any(|e| !e.gained.is_empty()) {
        Verdict::Needed
    } else if effects.iter().any(|e| e.changed > 0 || e.lost > 0) {
        Verdict::Active(rule.purpose())
    } else {
        Verdict::Redundant
    }
}

/// The programs of a variant's run that no deleted rule matches but that came out otherwise
/// than with every rule: each breaks the premise the audit stands on (a rule acts on its own
/// programs alone).
pub fn scope_breaks(
    base: &Listing,
    variant: &Listing,
    deleted_matched: &BTreeSet<Key>,
) -> Vec<Key> {
    programs(variant)
        .into_keys()
        .filter(|k| !deleted_matched.contains(k) && state(variant, k) != state(base, k))
        .collect()
}

/// What to do with a replacement shader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReplacementVerdict {
    /// No program of the archives scanned has its hash.
    Dead,
    /// The original program fails to translate on a host: needed.
    Needed,
    /// It traces rays (`.views`) and `SITES` has no entry for it: the translation would walk
    /// console structures the host does not have.
    Blocked,
    /// The original translates on every host: a candidate for retiring, by an in-game A/B.
    Translates,
}

impl ReplacementVerdict {
    pub fn label(self) -> &'static str {
        match self {
            ReplacementVerdict::Dead => "DEAD",
            ReplacementVerdict::Needed => "NEEDED-TO-TRANSLATE",
            ReplacementVerdict::Blocked => "BLOCKED",
            ReplacementVerdict::Translates => "TRANSLATES",
        }
    }
}

/// The verdict on a replacement from the listings of the revision (`translate-native` never
/// replaces), with the evidence: per host, what its program came to; and what else names it.
pub fn replacement(
    rep: &Replacement,
    rules: &[Rule],
    listings: &[(Host, &Listing)],
) -> (ReplacementVerdict, String) {
    let stage = rep.listing_stage();
    let mut found = false;
    let mut failures = Vec::new();
    let mut tables: BTreeSet<&str> = BTreeSet::new();
    for (host, l) in listings {
        for (k, p) in programs(l) {
            let k_stage = k.split_whitespace().last().unwrap_or("");
            if p.container != rep.hash || k_stage.split('.').next() != Some(stage) {
                continue;
            }
            found = true;
            tables.extend(
                rules
                    .iter()
                    .filter(|r| r.table != Table::Sites && matches(r, &p, *host))
                    .map(|r| r.table.name()),
            );
            match state(l, &k) {
                State::Emitted(_) => {}
                State::Failed(why) => failures.push(format!("{}: {why}", host.name())),
                State::Absent => failures.push(format!("{}: not translated", host.name())),
            }
        }
    }
    let hosts: Vec<&str> = listings.iter().map(|(h, _)| h.name()).collect();
    if !found {
        return (
            ReplacementVerdict::Dead,
            "no program of the archives has its hash and stage".to_owned(),
        );
    }
    if !failures.is_empty() {
        failures.dedup();
        return (ReplacementVerdict::Needed, failures.join("; "));
    }
    let sites = rules
        .iter()
        .any(|r| r.table == Table::Sites && r.key == rep.hash);
    let mut evidence = vec![format!(
        "the original translates on {}",
        hosts.join(" and ")
    )];
    if rep.files.contains("views") && !sites {
        evidence.push("it traces rays (.views) and SITES has no entry for it".to_owned());
        return (ReplacementVerdict::Blocked, evidence.join("; "));
    }
    if sites {
        evidence.push("SITES pair: the translation substitutes its walks".to_owned());
    }
    if !tables.is_empty() {
        let names: Vec<&str> = tables.into_iter().collect();
        evidence.push(format!("rule pair: also in {}", names.join(", ")));
    }
    if rep.files.contains("interface") {
        evidence.push(".interface obsolete: the original no longer fails".to_owned());
    }
    if rep.from_translation {
        evidence.push("made from the translation".to_owned());
    }
    (ReplacementVerdict::Translates, evidence.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lines::{code_line, dxil_line, rules_line};
    use crate::listing::parse_listing;

    fn rule(table: Table, key: &str) -> Rule {
        Rule {
            table,
            key: key.into(),
            detail: String::new(),
            wave32_only: false,
            note: String::new(),
        }
    }

    const A: &str = "aaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbb";
    const CODE_A: &str = "1111111111111111";

    /// A program of a test listing: container, dxil code, stage, gfx10 fnv, and the size it
    /// emitted or why it failed.
    type Fixture<'a> = (&'a str, &'a str, &'a str, u64, Result<usize, &'a str>);

    fn listing(programs: &[Fixture]) -> Listing {
        let mut lines = vec![format!("programs     1 translated of {}", programs.len())];
        for (c, d, stage, fnv, out) in programs {
            let label = format!("/s.rpf@0x10 name:{c} #{c} ~{d} {stage}");
            lines.push(code_line(&label, 64, *fnv));
            lines.push(rules_line(&label, None));
            lines.push(format!("{label}  time 5 us pipeline 0 us"));
            match out {
                Ok(size) => lines.push(dxil_line(&label, &vec![7; *size])),
                Err(reason) => lines.push(format!("{label}  {reason}")),
            }
        }
        parse_listing(&lines.join("\n"))
    }

    fn key(c: &str, d: &str, stage: &str) -> Key {
        format!("#{c} ~{d} {stage}")
    }

    #[test]
    fn programs_carry_the_keys_of_each_table_kind() {
        let mut text = String::new();
        text.push_str(&code_line(
            "/s@0x1 n #aaaaaaaaaaaaaaaa ~1111111111111111 Cs",
            2880,
            0xbb,
        ));
        text.push_str(
            "\n/s@0x1 n #aaaaaaaaaaaaaaaa ~1111111111111111 Cs  time 1 us pipeline 0 us\n",
        );
        text.push_str("/s@0x9 #cccccccccccccccc  no DXIL part (SM5 or older)\n");
        let p = programs(&parse_listing(&text));
        assert_eq!(
            p[&key(A, CODE_A, "Cs")],
            Program {
                container: A.into(),
                dxil: Some(CODE_A.into()),
                gfx10: Some("2880:00000000000000bb".into()),
            }
        );
        assert_eq!(
            p["#cccccccccccccccc"],
            Program {
                container: "cccccccccccccccc".into(),
                dxil: None,
                gfx10: None,
            }
        );
        assert_eq!(p.len(), 2);
    }

    #[test]
    fn each_table_matches_by_its_own_key() {
        let p = Program {
            container: A.into(),
            dxil: Some(CODE_A.into()),
            gfx10: Some("64:00000000000000bb".into()),
        };
        assert!(matches(&rule(Table::Whole, A), &p, Host::Nvidia));
        assert!(!matches(&rule(Table::Whole, CODE_A), &p, Host::Nvidia));
        assert!(matches(&rule(Table::Table, CODE_A), &p, Host::Amd));
        assert!(!matches(&rule(Table::Table, A), &p, Host::Amd));
        let code = rule(Table::Code, "64:00000000000000bb");
        assert!(matches(&code, &p, Host::Amd));
        let wave32 = Rule {
            wave32_only: true,
            ..code.clone()
        };
        assert!(matches(&wave32, &p, Host::Nvidia));
        // Off on a host of 64-lane waves, but the program has its key.
        assert!(!matches(&wave32, &p, Host::Amd));
        assert!(has_key(&wave32, &p));
        assert!(!matches(
            &rule(Table::Code, "64:00000000000000bc"),
            &p,
            Host::Nvidia
        ));
        assert!(matches(&rule(Table::UintBuffer, A), &p, Host::Amd));
        assert!(matches(&rule(Table::Sites, A), &p, Host::Amd));
    }

    #[test]
    fn no_program_has_two_rules_deleted_in_one_variant() {
        let set = |keys: &[&str]| {
            keys.iter()
                .map(|k| (*k).to_owned())
                .collect::<BTreeSet<_>>()
        };
        // p1 has rules 0, 1, 2; p2 rule 0 only; p3 rules 1 and 3; p4 rule 4 only.
        let matched = [
            set(&["p1", "p2"]),
            set(&["p1", "p3"]),
            set(&["p1"]),
            set(&["p3"]),
            set(&["p4"]),
        ];
        let v = variants(&matched);
        assert_eq!(v, [0, 1, 2, 0, 0]);
        for (i, a) in matched.iter().enumerate() {
            for (j, b) in matched.iter().enumerate().skip(i + 1) {
                if v[i] == v[j] {
                    assert!(
                        a.is_disjoint(b),
                        "rules {i} and {j} share a program and a variant"
                    );
                }
            }
        }
        assert!(variants(&[]).is_empty());
    }

    #[test]
    fn states_come_from_output_then_reason() {
        let l = listing(&[
            (A, CODE_A, "Cs", 1, Ok(10)),
            (B, CODE_A, "Ps", 2, Err("emit: no form")),
        ]);
        assert!(matches!(state(&l, &key(A, CODE_A, "Cs")), State::Emitted(o) if o.size == 10));
        assert_eq!(
            state(&l, &key(B, CODE_A, "Ps")),
            State::Failed("emit: no form".into())
        );
        assert_eq!(state(&l, "#ffffffffffffffff"), State::Absent);
    }

    /// Four programs: one changes, one gains a failure, one fails either way, one loses its
    /// failure; a fifth is not in the variant's run.
    #[test]
    fn an_effect_counts_each_kind_of_difference() {
        let progs = [
            ("1000000000000000", "same"),
            ("2000000000000000", "changed"),
            ("3000000000000000", "gained"),
            ("4000000000000000", "failing"),
            ("5000000000000000", "lost"),
        ];
        let k = |c: &str| key(c, CODE_A, "Cs");
        let base = listing(&[
            (progs[0].0, CODE_A, "Cs", 1, Ok(10)),
            (progs[1].0, CODE_A, "Cs", 1, Ok(10)),
            (progs[2].0, CODE_A, "Cs", 1, Ok(10)),
            (progs[3].0, CODE_A, "Cs", 1, Err("emit: x")),
            (progs[4].0, CODE_A, "Cs", 1, Err("emit: y")),
        ]);
        let variant = listing(&[
            (progs[0].0, CODE_A, "Cs", 1, Ok(10)),
            (progs[1].0, CODE_A, "Cs", 1, Ok(13)),
            (progs[2].0, CODE_A, "Cs", 1, Err("structure: z")),
            (progs[3].0, CODE_A, "Cs", 1, Err("emit: x")),
            (progs[4].0, CODE_A, "Cs", 1, Ok(4)),
        ]);
        let matched: Vec<Key> = progs.iter().map(|p| k(p.0)).collect();
        let e = effect(Host::Nvidia, &base, &variant, &matched);
        assert_eq!(
            e,
            HostEffect {
                host: Host::Nvidia,
                programs: 5,
                changed: 1,
                bytes: 3,
                gained: vec![(k(progs[2].0), "structure: z".into())],
                lost: 1,
                failing: vec![(k(progs[3].0), "emit: x".into())],
                missing: 0,
            }
        );
        let partial = listing(&[(progs[0].0, CODE_A, "Cs", 1, Ok(10))]);
        assert_eq!(effect(Host::Amd, &base, &partial, &matched).missing, 4);
    }

    fn quiet(host: Host, programs: usize) -> HostEffect {
        HostEffect {
            host,
            programs,
            changed: 0,
            bytes: 0,
            gained: Vec::new(),
            lost: 0,
            failing: Vec::new(),
            missing: 0,
        }
    }

    #[test]
    fn verdicts_follow_the_effects() {
        let whole = rule(Table::Whole, A);
        let both = [quiet(Host::Nvidia, 1), quiet(Host::Amd, 1)];
        assert_eq!(verdict(&whole, false, &[]), Verdict::Dead);
        assert_eq!(verdict(&whole, true, &both), Verdict::Redundant);
        // Changed on one host (inert on the other): active, by the table's purpose.
        let mut nv = both.clone();
        nv[0].changed = 1;
        assert_eq!(verdict(&whole, true, &nv), Verdict::Active(Purpose::Look));
        let chosen = rule(Table::ChosenSamplers, A);
        assert_eq!(
            verdict(&chosen, true, &nv),
            Verdict::Active(Purpose::Enabling)
        );
        // A failure gained on any host outweighs a change on another.
        let mut amd = nv.clone();
        amd[1].gained.push((key(A, CODE_A, "Cs"), "emit: x".into()));
        assert_eq!(verdict(&whole, true, &amd), Verdict::Needed);
        // A program that translates only without the rule: active.
        let mut lost = both.clone();
        lost[1].lost = 1;
        assert_eq!(verdict(&whole, true, &lost), Verdict::Active(Purpose::Look));
        // Failing either way changes nothing.
        let mut failing = both.clone();
        failing[0]
            .failing
            .push((key(A, CODE_A, "Cs"), "emit: x".into()));
        assert_eq!(verdict(&whole, true, &failing), Verdict::Redundant);
        // A feature is kept while present, dead when not.
        let sites = rule(Table::Sites, A);
        assert_eq!(verdict(&sites, true, &[]), Verdict::Keep);
        assert_eq!(verdict(&sites, false, &[]), Verdict::Dead);
    }

    #[test]
    fn a_program_no_deleted_rule_matches_must_not_change() {
        let base = listing(&[(A, CODE_A, "Vs", 1, Ok(10)), (A, CODE_A, "Ps", 2, Ok(20))]);
        let variant = listing(&[(A, CODE_A, "Vs", 1, Ok(11)), (A, CODE_A, "Ps", 2, Ok(21))]);
        // A CODE rule of the pixel program was deleted: its change is the rule's, the vertex
        // program's is not.
        let deleted: BTreeSet<Key> = [key(A, CODE_A, "Ps")].into();
        assert_eq!(
            scope_breaks(&base, &variant, &deleted),
            [key(A, CODE_A, "Vs")]
        );
        // Positive control: with both matched, nothing breaks.
        let both: BTreeSet<Key> = [key(A, CODE_A, "Ps"), key(A, CODE_A, "Vs")].into();
        assert!(scope_breaks(&base, &variant, &both).is_empty());
        assert!(scope_breaks(&base, &base, &BTreeSet::new()).is_empty());
    }

    fn rep(hash: &str, stage: &str, files: &[&str]) -> Replacement {
        Replacement {
            hash: hash.into(),
            stage: stage.into(),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            from_translation: false,
            first_comment: String::new(),
        }
    }

    #[test]
    fn replacements_are_judged_by_their_programs_on_every_host() {
        let nv = listing(&[(A, CODE_A, "Cs", 1, Ok(10)), (B, CODE_A, "Cs", 1, Ok(10))]);
        let amd_ok = listing(&[(A, CODE_A, "Cs", 1, Ok(10)), (B, CODE_A, "Cs", 1, Ok(10))]);
        let amd_fails = listing(&[
            (A, CODE_A, "Cs", 1, Err("emit: wave64 only")),
            (B, CODE_A, "Cs", 1, Ok(10)),
        ]);
        let hosts = |amd| [(Host::Nvidia, &nv), (Host::Amd, amd)];
        let plain = rep(A, "compute", &["hlsl"]);
        assert_eq!(
            replacement(&plain, &[], &hosts(&amd_ok)).0,
            ReplacementVerdict::Translates
        );
        let (v, evidence) = replacement(&plain, &[], &hosts(&amd_fails));
        assert_eq!(v, ReplacementVerdict::Needed);
        assert!(evidence.contains("emit: wave64 only"), "{evidence}");
        // Another stage of the container is not its program.
        assert_eq!(
            replacement(&rep(A, "pixel", &["hlsl"]), &[], &hosts(&amd_ok)).0,
            ReplacementVerdict::Dead
        );
        assert_eq!(
            replacement(
                &rep("cccccccccccccccc", "compute", &["hlsl"]),
                &[],
                &hosts(&amd_ok)
            )
            .0,
            ReplacementVerdict::Dead
        );
        // Ray tracing without a SITES entry is blocked; with one, a candidate that says so.
        let rt = rep(B, "compute", &["hlsl", "views"]);
        assert_eq!(
            replacement(&rt, &[], &hosts(&amd_ok)).0,
            ReplacementVerdict::Blocked
        );
        let (v, evidence) = replacement(&rt, &[rule(Table::Sites, B)], &hosts(&amd_ok));
        assert_eq!(v, ReplacementVerdict::Translates);
        assert!(evidence.contains("SITES"), "{evidence}");
    }
}
