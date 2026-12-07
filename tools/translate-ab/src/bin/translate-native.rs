//! `translate-native`: the translation half of `larp translate --list`, as a program that builds
//! and runs on a Linux host (`larp` itself is a Windows program, and under Wine its allocations
//! serialize on the process heap). It prints the lines `translate-ab` and `rule-audit` read: per
//! program a `time` line, `code` and `rules` lines (the keys the rules by hash know it by) and,
//! when it emitted, a `dxil` line with the hash of what it emitted, the reasons programs
//! stopped, and the `programs` summary. It does not replace shaders, validate, or
//! create host pipelines, and it translates as `larp translate` does with
//! `LARP_SHADER_REPLACE=0`, except that it translates every container where larp translates one
//! of those with the same DXIL code (see `winners`). Keep it in step with
//! `apps/larp/src/translate.rs`.

#[path = "../lines.rs"]
mod lines;

#[cfg(test)]
#[path = "../listing.rs"]
mod listing;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use lines::{code_line, dxil_line, rules_line, time_line};

use larp_game::sgd5;
use larp_shader::{
    Container, FourCC, HwStage, NativeProgram, ShaderError, emit, io, native_programs, resource,
    spill, structure,
};

/// Files above this size are skipped, as `larp translate` does.
const MAX_FILE: u64 = 2 << 30;

/// A shader container in a file: as is, or packed in an SGD5 record.
enum Source<'a> {
    Raw { offset: usize, data: &'a [u8] },
    Packed(sgd5::Record<'a>),
}

impl Source<'_> {
    fn bytes(&self) -> Option<std::borrow::Cow<'_, [u8]>> {
        match self {
            Source::Raw { data, .. } => Some(std::borrow::Cow::Borrowed(data)),
            Source::Packed(r) => r.unpack().map(std::borrow::Cow::Owned),
        }
    }

    fn label(&self) -> String {
        match self {
            Source::Raw { offset, .. } => format!("@{offset:#x}"),
            Source::Packed(r) => format!("@{:#x} {}", r.offset, r.name.unwrap_or("?")),
        }
    }
}

/// The packed records of SGD5 data, and every container stored as is.
fn sources(data: &[u8]) -> Vec<Source<'_>> {
    let mut out: Vec<Source<'_>> = Vec::new();
    if sgd5::is_sgd5(data) {
        out.extend(sgd5::records(data).map(Source::Packed));
    }
    let raw = memchr::memmem::find_iter(data, b"DXBC").filter_map(|offset| {
        let size = Container::parse(&data[offset..]).ok()?.size;
        Some(Source::Raw {
            offset,
            data: &data[offset..offset + size],
        })
    });
    out.extend(raw);
    out
}

#[derive(Default)]
struct Tally {
    containers: usize,
    duplicates: usize,
    programs: usize,
    translated: usize,
    instructions: usize,
    lines: Vec<String>,
}

impl Tally {
    fn fail(&mut self, reason: String, at: impl FnOnce() -> String) {
        let e = at();
        self.lines.push(format!("{e}  {reason}"));
    }

    fn merge(&mut self, o: Tally) {
        self.containers += o.containers;
        self.duplicates += o.duplicates;
        self.programs += o.programs;
        self.translated += o.translated;
        self.instructions += o.instructions;
        self.lines.extend(o.lines);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn parse_only(text: &str) -> HashSet<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// The files under `root` (itself, if it is one), sorted. A link given as `root` is followed;
/// links met inside folders only when they lead to a file, so a link back up cannot loop.
fn files(root: &Path, out: &mut Vec<PathBuf>) {
    walk(root, std::fs::metadata(root), out);
}

fn walk(path: &Path, meta: std::io::Result<std::fs::Metadata>, out: &mut Vec<PathBuf>) {
    let Ok(meta) = meta else {
        return;
    };
    if meta.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for e in entries {
            let meta = std::fs::symlink_metadata(&e).and_then(|m| {
                if m.is_symlink() {
                    std::fs::metadata(&e).map(|t| if t.is_file() { t } else { m })
                } else {
                    Ok(m)
                }
            });
            walk(&e, meta, out);
        }
    } else if meta.is_file() && meta.len() <= MAX_FILE {
        out.push(path.to_owned());
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut paths, mut jobs, mut only) = (Vec::new(), None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--list" => {}
            "--jobs" => jobs = it.next().and_then(|v| v.parse::<usize>().ok()),
            "--only" => only = it.next().cloned(),
            p if p.starts_with("--") => fatal(&format!("unknown option {p}")),
            p => paths.push(PathBuf::from(p)),
        }
    }
    if paths.is_empty() {
        fatal("usage: translate-native [--list] [--jobs <n>] [--only <file>] <path>...");
    }
    if std::env::var_os("LARP_VIEW_LIMIT").is_some() {
        fatal("LARP_VIEW_LIMIT is not supported: use larp translate");
    }
    if let Some(n) = std::env::var("LARP_HOST_MAX_WAVE")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        emit::set_host_max_wave(n);
    }
    let only = only.map(|f| {
        parse_only(&std::fs::read_to_string(&f).unwrap_or_else(|e| fatal(&format!("{f}: {e}"))))
    });
    let threads =
        jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
    let total = Mutex::new(Tally::default());
    let mut all = Vec::new();
    for root in &paths {
        files(root, &mut all);
    }
    // Which of the containers with the same bytes is translated, decided before any is.
    let mut idents = Vec::new();
    let mut counts = Vec::new();
    for file in &all {
        let data = std::fs::read(file).unwrap_or_default();
        let jobs = sources(&data);
        counts.push(jobs.len());
        idents.extend(in_parallel(threads, &jobs, ident));
    }
    let keep = winners(&idents);
    let mut first = 0;
    for (file, count) in all.iter().zip(counts) {
        let data = std::fs::read(file).unwrap_or_default();
        let jobs = sources(&data);
        if jobs.len() != count {
            fatal(&format!("{} changed while it was read", file.display()));
        }
        let keep = &keep[first..first + count];
        first += count;
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.min(jobs.len()) {
                s.spawn(|| {
                    let mut t = Tally::default();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(job) = jobs.get(i) else { break };
                        translate(job, file, keep[i], only.as_ref(), &mut t);
                    }
                    lock(&total).merge(t);
                });
            }
        });
    }
    let t = total.into_inner().unwrap_or_else(|e| e.into_inner());
    println!(
        "containers   {} ({} duplicates skipped)",
        t.containers, t.duplicates
    );
    println!(
        "programs     {} translated of {} ({} IR instructions)",
        t.translated, t.programs, t.instructions
    );
    let mut lines = t.lines;
    lines.sort();
    for l in lines {
        println!("{l}");
    }
}

fn fatal(message: &str) -> ! {
    eprintln!("translate-native: {message}");
    std::process::exit(2)
}

/// What a container is known by before it is translated: the hash of its bytes.
type Ident = [u8; 32];

fn ident(source: &Source) -> Option<Ident> {
    Some(*blake3::hash(&source.bytes()?).as_bytes())
}

/// `f` of each item, in their order, on `threads` threads.
fn in_parallel<T: Sync, R: Send>(
    threads: usize,
    items: &[T],
    f: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|s| {
        for _ in 0..threads.min(items.len()) {
            s.spawn(|| {
                let mut mine = Vec::new();
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    mine.push((i, f(item)));
                }
                lock(&done).extend(mine);
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

/// Whether each container is translated. Of containers with the same bytes, the first is (the
/// rest are listed as duplicates): what a container emits depends on its bytes alone. Containers
/// that only share their DXIL code are each translated, unlike in `larp translate`: most rules
/// are keyed by the whole container, so twins can emit differently. Unreadable containers are
/// all translated (to say why they fail).
fn winners(idents: &[Option<Ident>]) -> Vec<bool> {
    let mut seen = HashSet::new();
    idents
        .iter()
        .map(|id| id.is_none_or(|id| seen.insert(id)))
        .collect()
}

fn translate(
    source: &Source,
    path: &Path,
    keep: bool,
    only: Option<&HashSet<String>>,
    t: &mut Tally,
) {
    let example = || format!("{}{}", path.display(), source.label());
    let Some(bytes) = source.bytes() else {
        return t.fail("corrupt record".into(), example);
    };
    let hash = blake3::hash(&bytes).to_hex()[..16].to_owned();
    if only.is_some_and(|only| !only.contains(&hash)) {
        return;
    }
    let example = || format!("{}{} #{hash}", path.display(), source.label());
    t.containers += 1;
    if !keep {
        t.duplicates += 1;
        t.lines.push(format!("{}  duplicate", example()));
        return;
    }
    let Ok(container) = Container::parse(&bytes) else {
        return t.fail("no DXIL part (SM5 or older)".into(), example);
    };
    let Some(dxil) = container.part(FourCC::DXIL).map(|p| p.data) else {
        return t.fail("no DXIL part (SM5 or older)".into(), example);
    };
    let code = blake3::hash(dxil);
    let code16 = code.to_hex()[..16].to_owned();
    let example = || format!("{} ~{code16}", example());
    let programs = match native_programs(dxil) {
        Ok(p) => p,
        Err(e) => return t.fail(e.to_string(), example),
    };
    let rules = emit::rules_for(&bytes);
    // All zeros: no rule applies (`by_hash::NO_RULES`, which larp-shader does not export).
    let rules = (rules != [0; 32]).then_some(rules);
    translate_programs(&container, programs, rules.as_ref(), &example, t);
}

/// Translates each program and lists, besides what it emitted, the keys the rules by hash know
/// it by (its GFX10 code's, and which rules apply to its container: `rules`).
fn translate_programs(
    container: &Container,
    programs: Vec<NativeProgram>,
    rules: Option<&[u8; 32]>,
    example: &dyn Fn() -> String,
    t: &mut Tally,
) {
    let stages = stage_labels(&programs.iter().map(|p| p.stage).collect::<Vec<_>>());
    for (p, stage) in programs.into_iter().zip(stages) {
        let label = format!("{} {stage}", example());
        t.lines
            .push(code_line(&label, p.code.len(), emit::code_key(&p.code)));
        t.lines.push(rules_line(&label, rules));
        let started = Instant::now();
        let mut first = Tally::default();
        let emitted = translate_program(container, &p, &stage, example, &mut first);
        let quads = || spill::build(&p).is_ok_and(|q| !structure::live_quad_sources(&q).is_empty());
        if emitted || !quads() {
            t.lines.push(time_line(&label, started.elapsed()));
            t.merge(first);
            continue;
        }
        // As `larp translate` does: once more with the killed lanes leaving at the kill.
        let mut again = Tally::default();
        structure::without_live_quads(|| {
            translate_program(container, &p, &stage, example, &mut again)
        });
        t.lines.push(time_line(&label, started.elapsed()));
        t.merge(again);
    }
}

/// How each program of a container is named after its label: its stage, and where a container
/// has several of one stage, their place among them (`Ps.0`, `Ps.1`), so no two share a name.
fn stage_labels(stages: &[HwStage]) -> Vec<String> {
    stages
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let same = |t: &&HwStage| *t == s;
            if stages.iter().filter(same).count() == 1 {
                format!("{s:?}")
            } else {
                format!("{s:?}.{}", stages[..i].iter().filter(same).count())
            }
        })
        .collect()
}

/// Whether the program was emitted; the reasons it was not, and its `dxil` line, go to `t`.
fn translate_program(
    container: &Container,
    p: &NativeProgram,
    stage: &str,
    example: &dyn Fn() -> String,
    t: &mut Tally,
) -> bool {
    t.programs += 1;
    let at = |offset: usize| format!("{} {stage} at {offset:#x}", example());
    let plain = || format!("{} {stage}", example());
    let program = match spill::build(p) {
        Ok(program) => program,
        Err(e) => {
            let reason = match e {
                ShaderError::Unsupported { what, .. } => format!("unsupported: {what}"),
                e => e.to_string(),
            };
            t.fail(reason, plain);
            return false;
        }
    };
    let program = emit::sites::substituted(container, p, &program).unwrap_or(program);
    t.translated += 1;
    t.instructions += program.blocks.iter().map(|b| b.insts.len()).sum::<usize>();
    let structured = structure::structure(&program);
    let lanes = structured.as_ref().ok();
    let res = match resource::track(&program, &p.layout, p.stage, lanes) {
        Ok(r) => Some(r),
        Err(ShaderError::Unsupported { offset, what }) => {
            t.fail(format!("resources: {what}"), || at(offset));
            None
        }
        Err(e) => {
            t.fail(e.to_string(), plain);
            None
        }
    };
    let graphics = matches!(p.stage, HwStage::Vs | HwStage::Ps);
    let mut raised = None;
    if graphics || p.stage == HwStage::Cs || p.stage == HwStage::Ms {
        match io::raise(&program, p) {
            Ok(r) => raised = Some(r),
            Err(ShaderError::Unsupported { offset, what }) => {
                t.fail(format!("I/O: {what}"), || at(offset))
            }
            Err(e) => t.fail(e.to_string(), plain),
        }
    }
    let structured = match structured {
        Ok(s) => Some(s),
        Err(e) => {
            let reason = match e {
                ShaderError::Unsupported { what, .. } => format!("structure: {what}"),
                ShaderError::Isa { reason, .. } => format!("structure: {reason}"),
                e => e.to_string(),
            };
            t.fail(reason, plain);
            None
        }
    };
    let (Some(r), Some(i), Some(s)) = (res, raised, structured) else {
        return false;
    };
    match emit::emit(container, p, &program, &s, &i, &r) {
        Ok(shader) => {
            t.lines.push(dxil_line(&plain(), &shader.dxil));
            true
        }
        Err(ShaderError::Unsupported { offset, what }) => {
            t.fail(format!("emit: {what}"), || at(offset));
            false
        }
        Err(e) => {
            t.fail(format!("emit: {e}"), plain);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_containers_with_the_same_bytes_the_first_is_translated() {
        let idents = [Some([9; 32]), Some([4; 32]), Some([9; 32]), None, None];
        assert_eq!(winners(&idents), [true, true, false, true, true]);
    }

    /// Containers 3 and 9 hold the same code; a rule keyed by container 9, the larger of the two
    /// hashes, changes what 9 emits in head. The pass of each side lists what the
    /// containers it translates emit (here: 10 bytes, 11 for a container a rule applies to), and
    /// the comparison must see the change.
    #[test]
    fn a_rule_on_the_larger_of_two_twins_is_a_change() {
        let idents = [Some([9; 32]), Some([3; 32])];
        let pass = |rule_on: Option<u8>| {
            let keep = winners(&idents);
            let mut lines = Vec::new();
            for (i, c) in [9u8, 3].into_iter().enumerate().filter(|(i, _)| keep[*i]) {
                let hash = u64::from_ne_bytes([c; 8]);
                let label = format!("s.rpf@{i:#x} #{hash:016x} ~0707070707070707 Ps");
                let size = if rule_on == Some(c) { 11 } else { 10 };
                lines.push(dxil_line(&label, &vec![0; size]));
            }
            listing::parse_listing(&lines.join("\n"))
        };
        let (base, head) = (pass(None), pass(Some(9)));
        let changed = base
            .outputs
            .iter()
            .filter(|(k, b)| head.outputs.get(*k).is_some_and(|h| h != *b))
            .count();
        assert_eq!(
            changed, 1,
            "base {:?}\nhead {:?}",
            base.outputs, head.outputs
        );
        // Both twins are compared, each by its own name.
        assert_eq!(base.outputs.len(), 2);
    }

    #[test]
    fn parallel_results_keep_their_order() {
        let items: Vec<u32> = (0..1000).collect();
        let got = in_parallel(8, &items, |n| n * 2);
        assert_eq!(got, items.iter().map(|n| n * 2).collect::<Vec<_>>());
        assert!(in_parallel(8, &[] as &[u32], |n| *n).is_empty());
    }

    #[test]
    fn programs_of_one_stage_in_a_container_are_told_apart() {
        use HwStage::{Cs, Ps, Vs};
        assert_eq!(stage_labels(&[Vs, Ps]), ["Vs", "Ps"]);
        assert_eq!(
            stage_labels(&[Ps, Vs, Ps, Ps]),
            ["Ps.0", "Vs", "Ps.1", "Ps.2"]
        );
        assert_eq!(stage_labels(&[Cs]), ["Cs"]);
        assert!(stage_labels(&[]).is_empty());
    }

    #[test]
    fn an_only_file_lists_one_hash_per_line() {
        let mut got: Vec<_> =
            parse_only("00112233aabbccdd\n\n  # a note\n  ffeeddcc99887766  \r\n")
                .into_iter()
                .collect();
        got.sort();
        assert_eq!(got, ["00112233aabbccdd", "ffeeddcc99887766"]);
    }

    #[test]
    fn a_folder_is_searched_for_files() {
        let dir =
            std::env::temp_dir().join(format!("translate-native-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.bin"), [1]).unwrap();
        std::fs::write(dir.join("sub/b.bin"), [2]).unwrap();
        // A link back up is not followed (it would never end).
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, dir.join("sub/up")).unwrap();
        let mut out = Vec::new();
        files(&dir, &mut out);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(out, [dir.join("a.bin"), dir.join("sub/b.bin")]);
    }
}
