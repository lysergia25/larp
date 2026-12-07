//! One audit, start to end: the revision's rules and replacements, a full pass of its programs
//! per host, variants of it with rules deleted run on the programs those rules match, and the
//! report. The decisions are in the other modules of `audit`; this is the process around them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, UNIX_EPOCH};

use crate::cache::{self, KeyParts, Pass};
use crate::command::{self, Host, RunSpec};
use crate::key::{self, Tree};
use crate::listing::{Key, Listing};
use crate::session::{
    self, BUILD_ARGS, Cleanup, ERROR, Entry, Failure, GitTree, Revision, checkpoint, fail, git,
    interrupt,
};

use super::classify::{self, HostEffect, Program};
use super::inventory::{self, Rule, Table};
use super::report::{self, Archive, Meta, ReplacementRow, RuleRow};

#[derive(Debug, PartialEq)]
pub struct Options {
    /// The revision whose rules are audited.
    pub rev: String,
    /// The revision whose `tools/translate-ab` is built into the audited one.
    pub tool_rev: String,
    pub paths: Vec<PathBuf>,
    pub hosts: Vec<Host>,
    pub jobs: Option<usize>,
    pub cache: Option<PathBuf>,
    pub no_cache: bool,
    pub work: Option<PathBuf>,
    pub keep: bool,
    /// The report's files: `<out>.md`, `<out>.tsv`, `<out>-checks.md`.
    pub out: PathBuf,
}

pub const USAGE: &str = "\
usage: rule-audit --rev <rev> --out <prefix> [options] <shader file or folder>...

Finds the rules by hash (crates/larp-shader/src/emit/by_hash, emit/sites/table.rs) and the
replacement shaders (shaders/replace) of a revision that the title's programs no longer need:
DEAD (no program has the key), REDUNDANT (deleting the rule changes no program on any host),
NEEDED-TO-TRANSLATE (deleting it makes a program fail) or ACTIVE (it changes what a program
emits: an in-game check). Builds the revision with tools/translate-ab of --tool-rev, translates
every program once per host, then builds variants with rules deleted and translates only the
programs they match. Run it from a larp checkout.

  --rev <rev>             the revision audited (a branch, tag or hash)
  --out <prefix>          writes <prefix>.md, <prefix>.tsv and <prefix>-checks.md
  --tool-rev <rev>        whose tools/translate-ab is built into it (default HEAD)
  --host nvidia|amd|both  nvidia: 32-lane waves (LARP_HOST_MAX_WAVE=32); amd: no cap
                          (default both)
  --jobs <n>              worker threads of the passes (default: all cores)
  --cache <dir>           keep passes and executables there (default: the user's cache
                          folder, translate-ab); --no-cache: neither read nor write it
  --work <dir>            where the run makes a folder of its own, removed at the end
                          (default: temp dir); --keep: remove nothing

Exit: 0 the report is written; 2 an error, or the report's warnings say the audit's premise
broke (a program no deleted rule matches changed, or the inventory misses a rule).
";

pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        rev: String::new(),
        tool_rev: "HEAD".to_owned(),
        paths: Vec::new(),
        hosts: vec![Host::Nvidia, Host::Amd],
        jobs: None,
        cache: None,
        no_cache: false,
        work: None,
        keep: false,
        out: PathBuf::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or(format!("{flag} needs a value"));
        match a.as_str() {
            "--rev" => o.rev = value(a)?,
            "--tool-rev" => o.tool_rev = value(a)?,
            "--out" => o.out = value(a)?.into(),
            "--host" => {
                o.hosts = match value(a)?.as_str() {
                    "nvidia" => vec![Host::Nvidia],
                    "amd" => vec![Host::Amd],
                    "both" => vec![Host::Nvidia, Host::Amd],
                    _ => return Err("--host must be nvidia, amd or both".to_owned()),
                }
            }
            "--jobs" => match value(a)?.parse::<usize>() {
                Ok(n) if n >= 1 => o.jobs = Some(n),
                _ => return Err("--jobs must be a number of at least 1".to_owned()),
            },
            "--cache" => o.cache = Some(value(a)?.into()),
            "--no-cache" => o.no_cache = true,
            "--work" => o.work = Some(value(a)?.into()),
            "--keep" => o.keep = true,
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            path => o.paths.push(path.into()),
        }
    }
    if o.rev.is_empty() {
        return Err("--rev is required".to_owned());
    }
    if o.out.as_os_str().is_empty() {
        return Err("--out is required".to_owned());
    }
    if o.paths.is_empty() {
        return Err("no shader files or folders given".to_owned());
    }
    if o.no_cache && o.cache.is_some() {
        return Err("--cache and --no-cache contradict each other".to_owned());
    }
    Ok(o)
}

/// Seconds since 1970 as `YYYY-MM-DD HH:MM:SS UTC`.
pub fn utc(secs: u64) -> String {
    // Days to a civil date (Howard Hinnant's `civil_from_days`).
    let days = (secs / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let doe = days.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let s = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// A checkout's files on disk, for `key::translation_key` of a worktree with edited tables.
struct FsTree<'a> {
    root: &'a Path,
}

impl Tree for FsTree<'_> {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(self.root.join(path)).ok()
    }

    fn list(&self, dir: &str) -> Vec<String> {
        fn walk(root: &Path, rel: &str, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(root.join(rel)) else {
                return;
            };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let path = format!("{rel}/{name}");
                match e.file_type() {
                    Ok(t) if t.is_dir() => walk(root, &path, out),
                    Ok(t) if t.is_file() => out.push(path),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(self.root, dir, &mut out);
        out.sort();
        out
    }

    /// Not known on disk; the audit keys builds by the revision's git ids instead.
    fn id(&self, _: &str) -> Option<String> {
        None
    }
}

/// What every run of the audit shares.
struct Ctx<'a> {
    worktree: PathBuf,
    target: PathBuf,
    work: PathBuf,
    cache_root: Option<&'a Path>,
    engine: String,
    paths: Vec<PathBuf>,
    inputs: Vec<cache::InputFile>,
    jobs: Option<usize>,
    steps: Vec<(String, u64)>,
}

impl Ctx<'_> {
    fn step(&mut self, what: String, started: Instant) {
        let us = started.elapsed().as_micros() as u64;
        eprintln!("rule-audit: {what}: {}", crate::report::fmt_duration(us));
        self.steps.push((what, us));
    }

    /// The worktree's `translate-native`, built (or from the cache) as its files are now.
    fn exe(&mut self, name: &str) -> Result<PathBuf, Failure> {
        checkpoint()?;
        let translation = key::translation_key(&FsTree {
            root: &self.worktree,
        })
        .ok_or_else(|| Failure {
            message: "no translation key for the worktree (larp_shader::sources missing?)".into(),
            code: ERROR,
        })?;
        let exe_file = session::exe_file();
        let entry = self.cache_root.map(|root| {
            Entry::new(
                root,
                "audit-exe",
                format!(
                    "rule-audit translate-native\ntranslation {translation}\nengine {}\nrustflags {}\n",
                    self.engine,
                    std::env::var("RUSTFLAGS").unwrap_or_default()
                ),
            )
        });
        if let Some(kept) = entry.as_ref().and_then(|e| e.file(exe_file)) {
            eprintln!("rule-audit: {name} translate-native from the cache");
            return Ok(kept);
        }
        let started = Instant::now();
        eprintln!("rule-audit: building {name}");
        let mut cmd = Command::new("cargo");
        cmd.args(BUILD_ARGS)
            .arg("--target-dir")
            .arg(&self.target)
            .current_dir(&self.worktree)
            .stdout(Stdio::from(std::io::stderr()))
            .stdin(Stdio::null());
        let mut child =
            session::spawn(&mut cmd).or_else(|e| fail(format!("cannot run cargo: {e}"), ERROR))?;
        let status = session::wait(&mut child)?;
        if !status.success() {
            return fail(format!("{name} does not build ({status})"), ERROR);
        }
        let built = self.target.join("release").join(exe_file);
        let exe = self.work.join(format!("{name}-{exe_file}"));
        std::fs::copy(&built, &exe).or_else(|e| {
            fail(
                format!("no translate-native at {}: {e}", built.display()),
                ERROR,
            )
        })?;
        if let Some(entry) = &entry
            && let Err(e) = entry.put(exe_file, |tmp| std::fs::copy(&exe, tmp).map(drop))
        {
            eprintln!("rule-audit: cannot keep the {name} translate-native: {e}");
        }
        self.step(format!("build {name}"), started);
        Ok(exe)
    }

    /// A pass of `exe` on `host`: of every container, or of `only` (container hashes).
    fn pass(
        &mut self,
        name: &str,
        exe: &Path,
        host: Host,
        only: Option<&BTreeSet<String>>,
    ) -> Result<Listing, Failure> {
        checkpoint()?;
        let translation = key::translation_key(&FsTree {
            root: &self.worktree,
        })
        .unwrap_or_default();
        let only_text = only.map(|o| o.iter().map(|h| format!("{h}\n")).collect::<String>());
        let scope = only_text.as_ref().map_or("all".to_owned(), |t| {
            format!("only {}", cache::entry_name(t))
        });
        let entry = self.cache_root.map(|root| {
            Entry::new(
                root,
                "audit-pass",
                cache::key_text(&KeyParts {
                    translation: format!("{translation} {scope}"),
                    host: host.name().to_owned(),
                    env: session::inherited_env(),
                    inputs: self.inputs.clone(),
                    jobs: self.jobs,
                    engine: self.engine.clone(),
                }),
            )
        });
        let kept = entry
            .as_ref()
            .and_then(|e| e.file("pass.txt"))
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|t| cache::decode(&t).ok());
        if let Some(pass) = kept {
            eprintln!("rule-audit: {name} ({}) from the cache", host.name());
            return Ok(pass.listing);
        }
        let only_file = match &only_text {
            Some(text) => {
                let f = self.work.join(format!("only-{name}-{}.txt", host.name()));
                std::fs::write(&f, text)
                    .or_else(|e| fail(format!("{}: {e}", f.display()), ERROR))?;
                Some(f)
            }
            None => None,
        };
        let started = Instant::now();
        eprintln!(
            "rule-audit: {name} ({}, {} containers)",
            host.name(),
            only.map_or("all".to_owned(), |o| o.len().to_string())
        );
        let (wall_us, listing) = session::execute(&command::translate_invocation(&RunSpec {
            exe: exe.to_owned(),
            paths: self.paths.clone(),
            host,
            jobs: self.jobs,
            only: only_file,
        }))?;
        let pass = Pass { wall_us, listing };
        if let Some(entry) = &entry {
            let text = cache::encode(&pass);
            if let Err(e) = entry.put("pass.txt", |tmp| std::fs::write(tmp, text)) {
                eprintln!("rule-audit: cannot keep the pass: {e}");
            }
        }
        self.step(
            format!(
                "{name} {} ({} containers)",
                host.name(),
                only.map_or("all".to_owned(), |o| o.len().to_string())
            ),
            started,
        );
        Ok(pass.listing)
    }
}

/// The revision's file at `path` as text.
fn read_rev(tree: &GitTree, path: &str) -> Option<String> {
    tree.read(path).and_then(|b| String::from_utf8(b).ok())
}

/// Writes the tool revision's `tools/translate-ab` into the worktree, in place of its own.
fn overlay(tool: &GitTree, worktree: &Path) -> Result<(), Failure> {
    const DIR: &str = "tools/translate-ab";
    let _ = std::fs::remove_dir_all(worktree.join(DIR));
    let files = tool.list(DIR);
    if files.is_empty() {
        return fail(format!("{} has no {DIR}", tool.rev), ERROR);
    }
    for f in files {
        let bytes = tool.read(&f).ok_or_else(|| Failure {
            message: format!("cannot read {f} of {}", tool.rev),
            code: ERROR,
        })?;
        let path = worktree.join(&f);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .or_else(|e| fail(format!("{}: {e}", dir.display()), ERROR))?;
        }
        std::fs::write(&path, bytes)
            .or_else(|e| fail(format!("{}: {e}", path.display()), ERROR))?;
    }
    Ok(())
}

/// The shader files as the report names them.
fn archives(inputs: &[cache::InputFile]) -> Vec<Archive> {
    inputs
        .iter()
        .map(|f| {
            let meta = std::fs::metadata(&f.path).ok();
            let modified = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or("?".to_owned(), |d| utc(d.as_secs()));
            Archive {
                path: f.path.clone(),
                bytes: meta.map_or(0, |m| m.len()),
                modified,
                digest: f.digest.clone(),
            }
        })
        .collect()
}

/// At most five of `items`, and how many more.
fn some(items: &[String]) -> String {
    let more = items.len().saturating_sub(5);
    let head = items[..items.len().min(5)].join(", ");
    if more > 0 {
        format!("{head} (+{more})")
    } else {
        head
    }
}

pub fn run(o: &Options) -> Result<i32, Failure> {
    let started = Instant::now();
    interrupt::install();
    let repo = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    let rev: Revision = session::resolve("audited", &o.rev, &repo)?;
    let tool_rev: Revision = session::resolve("tool", &o.tool_rev, &repo)?;
    let rev_tree = GitTree {
        repo: &repo,
        rev: &rev.hash,
    };
    let tool_tree = GitTree {
        repo: &repo,
        rev: &tool_rev.hash,
    };
    let read = |p: &str| read_rev(&rev_tree, p);
    let rules = inventory::rules(&read).or_else(|e| fail(format!("{}: {e}", rev.label), ERROR))?;
    let names = rev_tree.list(inventory::REPLACE_DIR);
    let reps = inventory::replacements(&names, &read);
    eprintln!(
        "rule-audit: {}: {} rules ({} tables), {} replacements",
        rev.label,
        rules.len(),
        Table::ALL.len(),
        reps.len()
    );
    let engine = key::engine_digest(&tool_tree).ok_or_else(|| Failure {
        message: format!("{} has no tools/translate-ab", tool_rev.label),
        code: ERROR,
    })?;
    let engine = format!("{engine} on {}", key::build_key(&rev_tree));

    let work = session::work_dir(o.work.as_deref(), o.keep)
        .or_else(|e| fail(format!("work folder: {e}"), ERROR))?;
    eprintln!("rule-audit: working in {}", work.display());
    let mut cleanup = Cleanup {
        repo: repo.clone(),
        work: work.clone(),
        worktrees: Vec::new(),
        keep: o.keep,
    };
    let worktree = work.join("audit-wt");
    if worktree.exists() {
        git(
            &worktree,
            &["checkout", "-q", "--force", "--detach", &rev.hash],
        )?;
    } else {
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &worktree.display().to_string(),
                &rev.hash,
            ],
        )?;
    }
    cleanup.worktrees.push(worktree.clone());
    overlay(&tool_tree, &worktree)?;
    let paths: Vec<PathBuf> = o
        .paths
        .iter()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()))
        .collect();
    let inputs =
        session::input_files(&paths).or_else(|e| fail(format!("shader files: {e}"), ERROR))?;
    let cache_root = if o.no_cache {
        None
    } else {
        o.cache.clone().or_else(session::default_cache_dir)
    };
    let mut ctx = Ctx {
        worktree: worktree.clone(),
        target: work.join("target"),
        work: work.clone(),
        cache_root: cache_root.as_deref(),
        engine,
        paths,
        inputs,
        jobs: o.jobs,
        steps: Vec::new(),
    };

    // The revision as it is: every program, per host.
    let exe = ctx.exe("base")?;
    let mut base: Vec<(Host, Listing)> = Vec::new();
    for &host in &o.hosts {
        let l = ctx.pass("base", &exe, host, None)?;
        base.push((host, l));
    }
    let progs: Vec<BTreeMap<Key, Program>> =
        base.iter().map(|(_, l)| classify::programs(l)).collect();
    let mut warnings = Vec::new();
    let mut broken = false;
    // Per rule, per host: the programs it applies to.
    let matched: Vec<Vec<Vec<Key>>> = rules
        .iter()
        .map(|r| {
            base.iter()
                .zip(&progs)
                .map(|((host, _), p)| {
                    p.iter()
                        .filter(|(_, p)| classify::matches(r, p, *host))
                        .map(|(k, _)| k.clone())
                        .collect()
                })
                .collect()
        })
        .collect();
    let in_archive: Vec<bool> = rules
        .iter()
        .map(|r| {
            progs
                .iter()
                .any(|p| p.values().any(|p| classify::has_key(r, p)))
        })
        .collect();
    // The inventory against what the translator itself says applies (`rules` lines).
    for (hi, (host, l)) in base.iter().enumerate() {
        let listed: BTreeSet<&str> = l
            .rules
            .iter()
            .filter(|(_, d)| *d != "none")
            .filter_map(|(k, _)| progs[hi].get(k).map(|p| p.container.as_str()))
            .collect();
        let found = |code_too: bool| -> BTreeSet<&str> {
            rules
                .iter()
                .zip(&matched)
                .filter(|(r, _)| code_too || r.table != Table::Code)
                .flat_map(|(_, m)| m[hi].iter())
                .filter_map(|k| progs[hi].get(k).map(|p| p.container.as_str()))
                .collect()
        };
        let missed: Vec<String> = listed
            .difference(&found(true))
            .map(|c| (*c).to_owned())
            .collect();
        let unseen: Vec<String> = found(false)
            .difference(&listed)
            .map(|c| (*c).to_owned())
            .collect();
        if !missed.is_empty() {
            broken = true;
            warnings.push(format!(
                "{}: {} containers have rules by `rules_for` that no inventoried rule matches: {}",
                host.name(),
                missed.len(),
                some(&missed)
            ));
        }
        if !unseen.is_empty() {
            broken = true;
            warnings.push(format!(
                "{}: {} containers an inventoried rule matches have no rules by `rules_for`: {}",
                host.name(),
                unseen.len(),
                some(&unseen)
            ));
        }
    }

    // Variants: the rules that apply somewhere, no two of one program in the same variant.
    let testable: Vec<usize> = (0..rules.len())
        .filter(|&i| rules[i].table != Table::Sites && matched[i].iter().any(|m| !m.is_empty()))
        .collect();
    let sets: Vec<BTreeSet<Key>> = testable
        .iter()
        .map(|&i| matched[i].iter().flatten().cloned().collect())
        .collect();
    let colors = classify::variants(&sets);
    let count = colors.iter().max().map_or(0, |m| m + 1);
    let mut effects: Vec<Vec<HostEffect>> = vec![Vec::new(); rules.len()];
    let mut touched: BTreeSet<String> = BTreeSet::new();
    for v in 0..count {
        checkpoint()?;
        let gone: Vec<usize> = testable
            .iter()
            .zip(&colors)
            .filter(|(_, c)| **c == v)
            .map(|(i, _)| *i)
            .collect();
        let gone_rules: Vec<&Rule> = gone.iter().map(|&i| &rules[i]).collect();
        for path in &touched {
            let text = read(path).unwrap_or_default();
            std::fs::write(worktree.join(path), text)
                .or_else(|e| fail(format!("{path}: {e}"), ERROR))?;
        }
        let edited = inventory::delete(&read, &gone_rules)
            .or_else(|e| fail(format!("variant {}: {e}", v + 1), ERROR))?;
        for (path, text) in &edited {
            std::fs::write(worktree.join(path), text)
                .or_else(|e| fail(format!("{path}: {e}"), ERROR))?;
            touched.insert(path.clone());
        }
        let name = format!("variant-{}", v + 1);
        eprintln!(
            "rule-audit: {name}: {} rules deleted from {} files",
            gone.len(),
            edited.len()
        );
        let exe = ctx.exe(&name)?;
        for (hi, (host, base_l)) in base.iter().enumerate() {
            let deleted: BTreeSet<Key> = gone
                .iter()
                .flat_map(|&i| matched[i][hi].iter().cloned())
                .collect();
            if deleted.is_empty() {
                for &i in &gone {
                    effects[i].push(classify::effect(*host, base_l, base_l, &[]));
                }
                continue;
            }
            let containers: BTreeSet<String> = deleted
                .iter()
                .filter_map(|k| progs[hi].get(k).map(|p| p.container.clone()))
                .collect();
            let l = ctx.pass(&name, &exe, *host, Some(&containers))?;
            for &i in &gone {
                let e = classify::effect(*host, base_l, &l, &matched[i][hi]);
                if e.missing > 0 {
                    broken = true;
                    warnings.push(format!(
                        "{} {}: {} matched programs missing from a run",
                        rules[i].id(),
                        host.name(),
                        e.missing
                    ));
                }
                effects[i].push(e);
            }
            let breaks = classify::scope_breaks(base_l, &l, &deleted);
            if !breaks.is_empty() {
                broken = true;
                warnings.push(format!(
                    "{name} {}: {} programs no deleted rule matches came out otherwise: {}",
                    host.name(),
                    breaks.len(),
                    some(&breaks)
                ));
            }
        }
    }

    let first = |l: &Listing, k: &Key| l.names.get(k).cloned().unwrap_or_else(|| k.clone());
    let rows: Vec<RuleRow> = rules
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let names: Vec<String> = base
                .iter()
                .zip(&matched[i])
                .find(|(_, m)| !m.is_empty())
                .map(|((_, l), m)| m.iter().take(3).map(|k| first(l, k)).collect())
                .unwrap_or_default();
            RuleRow {
                rule: r.clone(),
                in_archive: in_archive[i],
                matched: base
                    .iter()
                    .zip(&matched[i])
                    .map(|((h, _), m)| (*h, m.len()))
                    .collect(),
                verdict: classify::verdict(r, in_archive[i], &effects[i]),
                effects: effects[i].clone(),
                names,
            }
        })
        .collect();
    let listings: Vec<(Host, &Listing)> = base.iter().map(|(h, l)| (*h, l)).collect();
    let rep_rows: Vec<ReplacementRow> = reps
        .iter()
        .map(|rep| {
            let (verdict, evidence) = classify::replacement(rep, &rules, &listings);
            ReplacementRow {
                rep: rep.clone(),
                verdict,
                evidence,
            }
        })
        .collect();
    let meta = Meta {
        rev: rev.label.clone(),
        commit: rev.hash.clone(),
        tool: tool_rev.label.clone(),
        archives: archives(&ctx.inputs),
        hosts: o.hosts.clone(),
        variants: count,
        steps: ctx.steps.clone(),
        total_us: started.elapsed().as_micros() as u64,
        warnings,
    };
    let out = |suffix: &str| PathBuf::from(format!("{}{suffix}", o.out.display()));
    for (file, text) in [
        (out(".md"), report::markdown(&meta, &rows, &rep_rows)),
        (out(".tsv"), report::tsv(&rows, &rep_rows)),
        (
            out("-checks.md"),
            report::checklist(&meta, &rows, &rep_rows),
        ),
    ] {
        std::fs::write(&file, text).or_else(|e| fail(format!("{}: {e}", file.display()), ERROR))?;
        println!("{}", file.display());
    }
    drop(cleanup);
    eprintln!(
        "rule-audit: {} ({}); {} in all",
        rev.label,
        rev.hash,
        crate::report::fmt_duration(started.elapsed().as_micros() as u64)
    );
    Ok(if broken { ERROR } else { 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn the_command_line_reads_as_documented() {
        let o = parse_args(&args("--rev upstream/main --out /r/audit /g/shaders.rpf")).unwrap();
        assert_eq!(
            o,
            Options {
                rev: "upstream/main".into(),
                tool_rev: "HEAD".into(),
                paths: vec!["/g/shaders.rpf".into()],
                hosts: vec![Host::Nvidia, Host::Amd],
                jobs: None,
                cache: None,
                no_cache: false,
                work: None,
                keep: false,
                out: "/r/audit".into(),
            }
        );
        let o = parse_args(&args(
            "--rev a --out o --tool-rev t --host amd --jobs 3 --cache /c --work /w --keep x y",
        ))
        .unwrap();
        assert_eq!(
            (o.tool_rev.as_str(), o.hosts, o.jobs, o.keep, o.paths.len()),
            ("t", vec![Host::Amd], Some(3), true, 2)
        );
        assert_eq!(o.cache, Some("/c".into()));
        for bad in [
            "--out o x",
            "--rev a x",
            "--rev a --out o",
            "--rev a --out o --host intel x",
            "--rev a --out o --jobs 0 x",
            "--rev a --out o --cache c --no-cache x",
            "--rev a --out o --frobnicate x",
            "--rev",
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn times_are_written_in_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        // `date -u -d @1763597160`: 2025-11-20 00:06:00.
        assert_eq!(utc(1_763_597_160), "2025-11-20 00:06:00 UTC");
        // A leap day.
        assert_eq!(utc(951_825_599), "2000-02-29 11:59:59 UTC");
    }
}
