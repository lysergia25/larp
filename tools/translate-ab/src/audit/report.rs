//! The audit's report: markdown for people, TSV for tools, and the list of in-game checks.

use crate::command::Host;

use super::classify::{HostEffect, ReplacementVerdict, Verdict};
use super::inventory::{Replacement, Rule};

/// One rule's findings.
#[derive(Debug, Clone)]
pub struct RuleRow {
    pub rule: Rule,
    /// Whether some program of the archives has its key.
    pub in_archive: bool,
    /// Per host: how many programs it applies to there.
    pub matched: Vec<(Host, usize)>,
    /// Per host, what deleting it did (none for rules not run: dead ones, `SITES`).
    pub effects: Vec<HostEffect>,
    pub verdict: Verdict,
    /// Readable names of the programs it matches (record name, hash, stage), first few.
    pub names: Vec<String>,
}

/// One replacement's findings.
#[derive(Debug, Clone)]
pub struct ReplacementRow {
    pub rep: Replacement,
    pub verdict: ReplacementVerdict,
    pub evidence: String,
}

/// A shader file scanned.
#[derive(Debug, Clone)]
pub struct Archive {
    pub path: String,
    pub bytes: u64,
    /// Its modification time as `date` prints it (UTC).
    pub modified: String,
    /// BLAKE3 of its bytes, hex.
    pub digest: String,
}

/// What the report says about the run itself.
#[derive(Debug, Clone, Default)]
pub struct Meta {
    /// The revision as given and its commit.
    pub rev: String,
    pub commit: String,
    /// The revision `translate-native` came from.
    pub tool: String,
    pub archives: Vec<Archive>,
    pub hosts: Vec<Host>,
    /// Variants built (each a build of the revision with some rules deleted).
    pub variants: usize,
    /// Steps and how long each took, in microseconds.
    pub steps: Vec<(String, u64)>,
    pub total_us: u64,
    /// What went against the audit's premises (scope breaks, programs the inventory missed).
    pub warnings: Vec<String>,
}

/// The TSV columns, in order.
pub const TSV_HEADER: &str =
    "rule\tkind\tkey\tin archive nvidia/amd\tchanged / failures gained\tverdict\tevidence";

/// One TSV line per rule, then one per replacement (rule = `replace:<hash>.<stage>`).
pub fn tsv(rows: &[RuleRow], reps: &[ReplacementRow]) -> String {
    let mut out = format!("{TSV_HEADER}\n");
    for r in rows {
        let fields = [
            r.rule.id(),
            kind(&r.rule),
            r.rule.key.clone(),
            in_archive_cell(r),
            effect_cell(r),
            r.verdict.label().to_owned(),
            evidence(r),
        ];
        out.push_str(&fields.map(|f| flat(&f)).join("\t"));
        out.push('\n');
    }
    for r in reps {
        let fields = [
            replacement_id(&r.rep),
            format!("replacement {}", files(&r.rep)),
            r.rep.hash.clone(),
            String::new(),
            String::new(),
            r.verdict.label().to_owned(),
            replacement_evidence(r),
        ];
        out.push_str(&fields.map(|f| flat(&f)).join("\t"));
        out.push('\n');
    }
    out
}

/// No tabs or line breaks.
fn flat(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

/// The table and what the entry says: `WHOLE LanePairs`.
fn kind(rule: &Rule) -> String {
    if rule.detail.is_empty() {
        rule.table.name().to_owned()
    } else {
        format!("{} {}", rule.table.name(), rule.detail)
    }
}

fn replacement_id(rep: &Replacement) -> String {
    format!("replace:{}.{}", rep.hash, rep.stage)
}

fn files(rep: &Replacement) -> String {
    rep.files.iter().cloned().collect::<Vec<_>>().join("+")
}

fn replacement_evidence(r: &ReplacementRow) -> String {
    if r.rep.first_comment.is_empty() {
        r.evidence.clone()
    } else {
        format!(
            "{}; header: {}",
            r.evidence,
            short(&r.rep.first_comment, 100)
        )
    }
}

/// At most `n` characters, with an ellipsis when cut.
fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        format!("{}...", s.chars().take(n).collect::<String>())
    }
}

/// `yes (3) / yes (0, rule off)` and the like: whether each host's listing has the key, and how
/// many programs it applies to there.
pub fn in_archive_cell(row: &RuleRow) -> String {
    row.matched
        .iter()
        .map(|(host, n)| {
            if !row.in_archive {
                "no".to_owned()
            } else if *n == 0 && row.rule.wave32_only && *host == Host::Amd {
                "yes (0, rule off)".to_owned()
            } else {
                format!("yes ({n})")
            }
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Per host: `nvidia 2/5 changed (-1,234 B), 0 gained`, or `inert`.
pub fn effect_cell(row: &RuleRow) -> String {
    row.effects
        .iter()
        .map(|e| {
            if e.programs == 0 {
                return format!("{} inert (no program)", e.host.name());
            }
            let mut cell = format!("{} {}/{} changed", e.host.name(), e.changed, e.programs);
            if e.bytes != 0 {
                cell.push_str(&format!(" ({} B)", signed_bytes(e.bytes)));
            }
            cell.push_str(&format!(", {} gained", e.gained.len()));
            if e.lost > 0 {
                cell.push_str(&format!(", {} lost", e.lost));
            }
            if e.missing > 0 {
                cell.push_str(&format!(", {} missing", e.missing));
            }
            cell
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Why the verdict: the failure gained, the programs failing either way, the purpose.
pub fn evidence(row: &RuleRow) -> String {
    let mut parts: Vec<String> = Vec::new();
    match row.verdict {
        Verdict::Dead => parts.push("no program of the archives scanned has its key".to_owned()),
        Verdict::Keep => parts.push("ray tracing feature: kept while it is on".to_owned()),
        _ => {}
    }
    for e in &row.effects {
        if let Some((k, why)) = e.gained.first() {
            parts.push(format!("{} without it: {k} fails: {why}", e.host.name()));
        }
        if e.lost > 0 {
            parts.push(format!(
                "{}: {} program(s) translate only without it",
                e.host.name(),
                e.lost
            ));
        }
        if let Some((_, why)) = e.failing.first() {
            parts.push(format!(
                "{}: {} program(s) fail with and without it ({why})",
                e.host.name(),
                e.failing.len()
            ));
        }
    }
    let active = matches!(row.verdict, Verdict::Active(_));
    for e in row.effects.iter().filter(|_| active) {
        if e.programs > 0 && e.changed == 0 && e.gained.is_empty() && e.lost == 0 {
            parts.push(format!("inert on {}", e.host.name()));
        }
    }
    if let Some(name) = row.names.first() {
        let more = row.names.len().saturating_sub(1);
        let more = if more > 0 {
            format!(" (+{more})")
        } else {
            String::new()
        };
        parts.push(format!("program {name}{more}"));
    }
    if !row.rule.note.is_empty() {
        parts.push(format!("entry: {}", short(&row.rule.note, 140)));
    }
    parts.join("; ")
}

/// `label n` for each verdict, most first.
fn counts<'a>(labels: impl Iterator<Item = &'a str>) -> String {
    let mut by: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for l in labels {
        *by.entry(l).or_default() += 1;
    }
    let mut v: Vec<(&str, usize)> = by.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    v.iter()
        .map(|(l, n)| format!("{l} {n}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn cell(s: &str) -> String {
    flat(s).replace('|', "\\|")
}

/// The markdown report.
pub fn markdown(meta: &Meta, rows: &[RuleRow], reps: &[ReplacementRow]) -> String {
    let mut out = format!(
        "# rule-audit: `{}` ({})\n\nWhich rules by hash and replacement shaders larp no longer \
         needs for the programs of the archives below. A rule is DEAD when no program has its key, \
         REDUNDANT when deleting it changes no program's output or failure on any host, \
         NEEDED-TO-TRANSLATE when deleting it makes a program fail, ACTIVE when it changes what a \
         program emits (checklist: the `-checks.md` file). Outputs are compared by size and \
         BLAKE3 of the emitted DXIL (`translate-native`: no validation, no pipelines).\n\n",
        meta.rev, meta.commit
    );
    out.push_str("Archives scanned (DEAD holds for these only):\n\n");
    for a in &meta.archives {
        out.push_str(&format!(
            "- `{}`: {} bytes, modified {}, BLAKE3 {}\n",
            a.path,
            signed_bytes(a.bytes as i64).trim_start_matches('+'),
            a.modified,
            &a.digest[..a.digest.len().min(16)]
        ));
    }
    let hosts: Vec<&str> = meta.hosts.iter().map(|h| h.describe()).collect();
    out.push_str(&format!(
        "\nHosts: {}. translate-native from `{}`. Variants built: {}. Wall time: {}.\n\n",
        hosts.join("; "),
        meta.tool,
        meta.variants,
        crate::report::fmt_duration(meta.total_us)
    ));
    out.push_str(&format!(
        "Rules: {} ({}).\n\nReplacements: {} ({}).\n",
        rows.len(),
        counts(rows.iter().map(|r| r.verdict.label())),
        reps.len(),
        counts(reps.iter().map(|r| r.verdict.label()))
    ));
    if !meta.warnings.is_empty() {
        out.push_str("\n## Warnings\n\n");
        for w in &meta.warnings {
            out.push_str(&format!("- {w}\n"));
        }
    }
    out.push_str(
        "\n## Rules\n\n| rule | kind | key | in archive nvidia/amd | changed / failures gained \
         | verdict | evidence |\n|---|---|---|---|---|---|---|\n",
    );
    let mut sorted: Vec<&RuleRow> = rows.iter().collect();
    sorted.sort_by_key(|r| r.verdict);
    for r in sorted {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} |\n",
            cell(&r.rule.id()),
            cell(&kind(&r.rule)),
            cell(&r.rule.key),
            cell(&in_archive_cell(r)),
            cell(&effect_cell(r)),
            r.verdict.label(),
            cell(&evidence(r))
        ));
    }
    out.push_str(
        "\n## Replacements\n\n| replacement | files | verdict | evidence |\n|---|---|---|---|\n",
    );
    let mut sorted: Vec<&ReplacementRow> = reps.iter().collect();
    sorted.sort_by_key(|r| r.verdict);
    for r in sorted {
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            replacement_id(&r.rep),
            files(&r.rep),
            r.verdict.label(),
            cell(&replacement_evidence(r))
        ));
    }
    if !meta.steps.is_empty() {
        out.push_str("\n## Steps\n\n");
        for (what, us) in &meta.steps {
            out.push_str(&format!("- {what}: {}\n", crate::report::fmt_duration(*us)));
        }
    }
    out
}

/// The in-game checks: one entry per active rule (and per replacement that translates).
pub fn checklist(meta: &Meta, rows: &[RuleRow], reps: &[ReplacementRow]) -> String {
    let mut out = format!(
        "# rule-audit in-game checks: `{}` ({})\n\nEach rule below changes what its programs \
         emit when deleted, and they still translate: whether the change is visible (or, for \
         perf, measurable with larp-stats; for needs-device, accepted by that vendor's driver) \
         decides. A/B: a build with the entry deleted from its file, as rule-audit deletes it, \
         against one with it.\n",
        meta.rev, meta.commit
    );
    let active: Vec<&RuleRow> = rows
        .iter()
        .filter(|r| matches!(r.verdict, Verdict::Active(_)))
        .collect();
    for (n, r) in active.iter().enumerate() {
        out.push_str(&format!(
            "\n## {}. {} ({}) - {}\n\n",
            n + 1,
            r.rule.id(),
            kind(&r.rule),
            r.verdict.label()
        ));
        if !r.names.is_empty() {
            out.push_str(&format!("- programs: {}\n", r.names.join(", ")));
        }
        if !r.rule.note.is_empty() {
            out.push_str(&format!("- the entry says: {}\n", r.rule.note));
        }
        out.push_str(&format!("- deleting it: {}\n", effect_cell(r)));
        out.push_str(&format!(
            "- delete: the {} entry with key {} in `{}`\n",
            r.rule.table.name(),
            r.rule.key,
            r.rule.table.file()
        ));
    }
    let candidates: Vec<&ReplacementRow> = reps
        .iter()
        .filter(|r| r.verdict == ReplacementVerdict::Translates)
        .collect();
    if !candidates.is_empty() {
        out.push_str(
            "\n## Replacements whose original translates on every host\n\nA/B: the play build \
             with `LARP_NATIVE_SHADERS=<hash>` (or a `LARP_SHADER_REPLACE` folder without the \
             file) against the replacement.\n\n",
        );
        for r in candidates {
            out.push_str(&format!(
                "- {} ({}): {}\n",
                replacement_id(&r.rep),
                files(&r.rep),
                replacement_evidence(r)
            ));
        }
    }
    out
}

/// `-1,234` / `+56`.
pub fn signed_bytes(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match n.signum() {
        -1 => format!("-{grouped}"),
        1 => format!("+{grouped}"),
        _ => grouped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::inventory::{Purpose, Table};

    fn rule(table: Table, key: &str, note: &str) -> Rule {
        Rule {
            table,
            key: key.into(),
            detail: if table == Table::Whole {
                "LanePairs".into()
            } else {
                String::new()
            },
            wave32_only: false,
            note: note.into(),
        }
    }

    fn effect(host: Host, programs: usize, changed: usize, bytes: i64) -> HostEffect {
        HostEffect {
            host,
            programs,
            changed,
            bytes,
            gained: Vec::new(),
            lost: 0,
            failing: Vec::new(),
            missing: 0,
        }
    }

    fn rows() -> Vec<RuleRow> {
        vec![
            RuleRow {
                rule: rule(
                    Table::Whole,
                    "804b342cb4b9d1e9",
                    "CS_ShadowRenderTiledMiscCB (two waves).",
                ),
                in_archive: true,
                matched: vec![(Host::Nvidia, 1), (Host::Amd, 1)],
                effects: vec![
                    effect(Host::Nvidia, 1, 1, -12345),
                    effect(Host::Amd, 1, 0, 0),
                ],
                verdict: Verdict::Active(Purpose::Look),
                names: vec![
                    "cascadeshadows:CS_ShadowRenderTiledMiscCB #804b342cb4b9d1e9 Cs".into(),
                ],
            },
            RuleRow {
                rule: rule(Table::Alike, "0a5d4f9047b3dce4", "CS_A"),
                in_archive: false,
                matched: vec![(Host::Nvidia, 0), (Host::Amd, 0)],
                effects: Vec::new(),
                verdict: Verdict::Dead,
                names: Vec::new(),
            },
            RuleRow {
                rule: rule(Table::StrippedGone, "e75ab410050ae3e0", "CSVegetation"),
                in_archive: true,
                matched: vec![(Host::Nvidia, 2), (Host::Amd, 2)],
                effects: vec![effect(Host::Nvidia, 2, 0, 0), effect(Host::Amd, 2, 0, 0)],
                verdict: Verdict::Redundant,
                names: vec!["a #e75ab410050ae3e0 Cs".into()],
            },
        ]
    }

    fn reps() -> Vec<ReplacementRow> {
        vec![ReplacementRow {
            rep: Replacement {
                hash: "002e93a6cc2aa355".into(),
                stage: "compute".into(),
                files: ["hlsl".to_owned(), "views".to_owned()].into(),
                from_translation: true,
                first_comment: "CS_Thing".into(),
            },
            verdict: ReplacementVerdict::Blocked,
            evidence: "traces rays (.views); no SITES entry".into(),
        }]
    }

    fn meta() -> Meta {
        Meta {
            rev: "upstream/main".into(),
            commit: "58079994".into(),
            tool: "prikhi/rule-audit".into(),
            archives: vec![Archive {
                path: "/g/shaders.rpf".into(),
                bytes: 411_695_600,
                modified: "2025-11-20 00:06:00 UTC".into(),
                digest: "ab".repeat(32),
            }],
            hosts: vec![Host::Nvidia, Host::Amd],
            variants: 1,
            steps: vec![("full pass nvidia".into(), 98_500_000)],
            total_us: 600_000_000,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn signed_bytes_group_thousands() {
        assert_eq!(signed_bytes(-12345), "-12,345");
        assert_eq!(signed_bytes(56), "+56");
        assert_eq!(signed_bytes(0), "0");
        assert_eq!(signed_bytes(1_000_000), "+1,000,000");
    }

    #[test]
    fn the_tsv_has_one_line_per_rule_and_replacement() {
        let t = tsv(&rows(), &reps());
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines[0], TSV_HEADER);
        assert_eq!(lines.len(), 1 + 3 + 1);
        let first: Vec<&str> = lines[1].split('\t').collect();
        assert_eq!(first.len(), 7);
        assert_eq!(
            &first[..6],
            [
                "whole:804b342cb4b9d1e9",
                "WHOLE LanePairs",
                "804b342cb4b9d1e9",
                "yes (1) / yes (1)",
                "nvidia 1/1 changed (-12,345 B), 0 gained; amd 0/1 changed, 0 gained",
                "ACTIVE (look)",
            ]
        );
        assert!(
            first[6].contains("CS_ShadowRenderTiledMiscCB"),
            "{}",
            first[6]
        );
        let dead: Vec<&str> = lines[2].split('\t').collect();
        assert_eq!((dead[3], dead[5]), ("no / no", "DEAD"));
        let rep: Vec<&str> = lines[4].split('\t').collect();
        assert_eq!(
            &rep[..6],
            [
                "replace:002e93a6cc2aa355.compute",
                "replacement hlsl+views",
                "002e93a6cc2aa355",
                "",
                "",
                "BLOCKED"
            ]
        );
        // No field holds a tab or a line break.
        assert!(t.lines().all(|l| l.split('\t').count() == 7));
    }

    #[test]
    fn the_markdown_names_the_archive_and_counts_each_verdict() {
        let md = markdown(&meta(), &rows(), &reps());
        assert!(md.contains("/g/shaders.rpf"), "{md}");
        assert!(md.contains("411,695,600 bytes"), "{md}");
        assert!(md.contains("upstream/main"), "{md}");
        assert!(md.contains("ACTIVE (look) 1"), "{md}");
        assert!(md.contains("DEAD 1"), "{md}");
        assert!(md.contains("REDUNDANT 1"), "{md}");
        assert!(md.contains("BLOCKED 1"), "{md}");
        assert!(md.contains("| whole:804b342cb4b9d1e9 |"), "{md}");
    }

    #[test]
    fn the_checklist_holds_the_active_rules_only() {
        let c = checklist(&meta(), &rows(), &reps());
        assert!(c.contains("whole:804b342cb4b9d1e9"), "{c}");
        assert!(c.contains("CS_ShadowRenderTiledMiscCB"), "{c}");
        assert!(c.contains("-12,345 B"), "{c}");
        assert!(!c.contains("alike:0a5d4f9047b3dce4"), "{c}");
        assert!(!c.contains("stripped_gone:e75ab410050ae3e0"), "{c}");
    }
}
