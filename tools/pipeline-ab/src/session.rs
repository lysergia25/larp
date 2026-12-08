//! One comparison, start to end: build both benches, run their passes, report.
//! The decisions are in the other modules; this is the process and file handling around them.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Instant;

use translate_ab::process::{
    BUILD_FAILED, ERROR, Failure, checkpoint, drain, fail, git, interrupt, spawn, wait,
};
use translate_ab::store::{Entry, default_cache_dir};
use translate_ab::work::{self, Revision, work_dir};

use crate::options::{DriverCache, Options};
use crate::output::{self, PassOutput};
use crate::overlay;
use crate::report::{self, Meta, Run, Side};
use crate::runner::{self, Invocation, PassSpec, Platform, Wine};

/// The last lines of a child's output, for an error message.
fn tail(bytes: &[u8], lines: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let last: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .rev()
        .take(lines)
        .collect();
    last.into_iter().rev().collect::<Vec<_>>().join("\n    ")
}

/// Runs a command to its end: its status, standard output and standard error.
fn execute(inv: &Invocation) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), Failure> {
    checkpoint()?;
    let mut cmd = Command::new(&inv.program);
    cmd.args(&inv.args)
        .envs(inv.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&inv.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for k in &inv.unset {
        cmd.env_remove(k);
    }
    let mut child =
        spawn(&mut cmd).or_else(|e| fail(format!("cannot run {}: {e}", inv.program), ERROR))?;
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let status = wait(&mut child)?;
    Ok((
        status,
        stdout.join().unwrap_or_default(),
        stderr.join().unwrap_or_default(),
    ))
}

/// Git's id of `path` in revision `rev`, if it has one.
fn git_id(repo: &Path, rev: &str, path: &str) -> Option<String> {
    git(
        repo,
        &["rev-parse", "--verify", "--quiet", &format!("{rev}:{path}")],
    )
    .ok()
}

/// A file of revision `rev`, if it has it.
fn git_file(repo: &Path, rev: &str, path: &str) -> Option<String> {
    git(repo, &["show", &format!("{rev}:{path}")]).ok()
}

/// A revision as the library resolves it, labelled by its short hash alone when a hash (whole or
/// cut) is what was given.
fn resolve(which: &str, rev: &str, repo: &Path) -> Result<Revision, Failure> {
    let mut r = work::resolve(which, rev, repo)?;
    if r.hash.starts_with(rev) {
        r.label = r.hash[..r.hash.len().min(10)].to_owned();
    }
    Ok(r)
}

/// Removes what a session made (`work::Cleanup`), ending the Wine prefix's server first.
struct Cleanup {
    wine: Option<Wine>,
    inner: work::Cleanup,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(wine) = &self.wine {
            end_wineserver(wine);
        }
        // Then `inner` removes the worktrees and the run's folder.
    }
}

/// How many built benches the cache keeps: the ones used last.
const CACHE_KEEP: usize = 10;

/// The error, with the path it was met at.
fn at(path: &Path) -> impl FnOnce(std::io::Error) -> std::io::Error + '_ {
    move |e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// The files of a pipelines folder a run copies: every file directly in it (links followed to
/// files); its folders, the blob stores, are not read. A folder without the creations list is
/// not one.
fn list_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let list = dir.join("created-pipelines.bin");
    if !std::fs::metadata(&list).map_err(at(&list))?.is_file() {
        return Err(std::io::Error::other(format!(
            "{} is not a file",
            list.display()
        )));
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(at(dir))? {
        let path = entry.map_err(at(dir))?.path();
        if std::fs::metadata(&path).map_err(at(&path))?.is_file() {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}

/// A new folder with copies of the list files: what one side's passes read and append to.
fn make_view(view: &Path, files: &[PathBuf]) -> std::io::Result<()> {
    std::fs::create_dir_all(view).map_err(at(view))?;
    for f in files {
        let to = view.join(f.file_name().unwrap_or_default());
        std::fs::copy(f, &to).map_err(at(f))?;
    }
    Ok(())
}

/// The cargo command that builds larp-gpu's test binary with the bench, for Windows: with
/// `cargo xwin` from another host. `--locked`: by the revision's own lock file.
fn build_args() -> Vec<&'static str> {
    let mut args = if cfg!(windows) {
        vec!["test"]
    } else {
        vec!["xwin", "test", "--target", "x86_64-pc-windows-msvc"]
    };
    args.extend([
        "--release",
        "--locked",
        "--no-run",
        "--message-format=json-render-diagnostics",
        "-p",
        "larp-gpu",
        "--lib",
    ]);
    args
}

/// Builds and keeps the benches.
struct Builder<'a> {
    repo: &'a Path,
    work: &'a Path,
    target_dir: PathBuf,
}

impl Builder<'_> {
    /// Builds the revision's bench in a worktree of its own and copies it out of the target
    /// folder.
    fn build(
        &self,
        which: &str,
        rev: &Revision,
        cleanup: &mut Cleanup,
    ) -> Result<PathBuf, Failure> {
        checkpoint()?;
        let lacks = overlay::missing(|f| git_file(self.repo, &rev.hash, f));
        if !lacks.is_empty() {
            return fail(
                format!(
                    "the bench does not fit {}: it lacks {}",
                    rev.label,
                    lacks.join(", ")
                ),
                BUILD_FAILED,
            );
        }
        let worktree = self.work.join(format!("{which}-wt"));
        eprintln!(
            "pipeline-ab: building {}'s bench in {}",
            rev.label,
            worktree.display()
        );
        // --force: over the bench a run with --keep added before.
        work::worktree(self.repo, &worktree, &rev.hash, true, &mut cleanup.inner)?;
        overlay::apply(&worktree).or_else(|e| {
            fail(
                format!("adding the bench to {}: {e}", worktree.display()),
                ERROR,
            )
        })?;
        checkpoint()?;
        let mut cmd = Command::new("cargo");
        cmd.args(build_args())
            .arg("--target-dir")
            .arg(&self.target_dir)
            .current_dir(&worktree)
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        let mut child =
            spawn(&mut cmd).or_else(|e| fail(format!("cannot run cargo: {e}"), ERROR))?;
        let messages = drain(child.stdout.take());
        let status = wait(&mut child)?;
        let messages = String::from_utf8_lossy(&messages.join().unwrap_or_default()).into_owned();
        if !status.success() {
            return fail(
                format!(
                    "{}'s bench does not build ({status}); cargo's errors are above",
                    rev.label
                ),
                BUILD_FAILED,
            );
        }
        let Some(built) = output::test_executable(&messages, "larp_gpu") else {
            return fail("cargo named no larp-gpu test executable", ERROR);
        };
        let exe = self.work.join(format!("{which}-bench.exe"));
        std::fs::copy(&built, &exe)
            .or_else(|e| fail(format!("copying the bench {built}: {e}"), ERROR))?;
        Ok(exe)
    }
}

/// Ends a prefix's wineserver and its processes, and waits for that.
fn end_wineserver(wine: &Wine) {
    let _ = Command::new(&wine.wineserver)
        .arg("-k")
        .env("WINEPREFIX", &wine.prefix)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Makes the run's own Wine prefix.
fn make_prefix(wine: &Wine) -> Result<(), Failure> {
    std::fs::create_dir_all(&wine.prefix).or_else(|e| fail(at(&wine.prefix)(e), ERROR))?;
    let (env, unset) = runner::wine_env(wine);
    let inv = Invocation {
        program: wine.wine.clone(),
        args: vec!["wineboot".into(), "--init".into()],
        env,
        unset,
        dir: wine.prefix.clone(),
    };
    let (status, _, stderr) = execute(&inv)?;
    if !status.success() {
        return fail(
            format!(
                "making the Wine prefix {} failed ({status}): {}",
                wine.prefix.display(),
                tail(&stderr, 5)
            ),
            ERROR,
        );
    }
    end_wineserver(wine);
    Ok(())
}

/// The folder a side's bench runs from: the bench as `larp.exe` and, under Wine, Proton's DLLs.
fn make_run_dir(dir: &Path, exe: &Path, platform: &Platform) -> Result<(), Failure> {
    let copy = |from: &Path, to: &Path| {
        std::fs::copy(from, to)
            .map(drop)
            .or_else(|e| fail(at(from)(e), ERROR))
    };
    std::fs::create_dir_all(dir).or_else(|e| fail(at(dir)(e), ERROR))?;
    copy(exe, &dir.join(runner::EXE_NAME))?;
    if let Platform::Wine(wine) = platform {
        for (from, name) in runner::proton_dlls(&wine.proton) {
            copy(&from, &dir.join(name))?;
        }
    }
    Ok(())
}

/// A pass's result from its exit and output: a bench that failed fails the run, result line or
/// not, and the error ends with what it printed last.
fn judge_pass(
    which: &str,
    exit: Result<(), impl Display>,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<PassOutput, String> {
    let parsed = output::parse_pass(&String::from_utf8_lossy(stdout));
    let problem = match (exit, parsed) {
        (Ok(()), Ok(pass)) => return Ok(pass),
        (Err(status), _) => format!("the bench failed ({status})"),
        (Ok(()), Err(e)) => e,
    };
    let mut message = format!(
        "{which}'s bench: {problem}; its output ends:\n    {}\n    {}",
        tail(stdout, 5),
        tail(stderr, 10)
    );
    let text = [
        String::from_utf8_lossy(stdout),
        String::from_utf8_lossy(stderr),
    ]
    .concat();
    if text.contains("a D3D12 device") {
        message.push_str(
            "\nno D3D12 device: under Wine with no display, vkd3d-proton needs a Vulkan driver \
             with VK_EXT_headless_surface (see the README)",
        );
    }
    Err(message)
}

/// What the passes of every run share.
struct Passes<'a> {
    o: &'a Options,
    platform: &'a Platform,
    work: &'a Path,
    files: Vec<PathBuf>,
    shader_replace: Option<PathBuf>,
}

impl Passes<'_> {
    /// One pass of a side's bench on a view.
    fn pass(
        &self,
        which: &str,
        view: &Path,
        driver_dir: Option<&Path>,
    ) -> Result<PassOutput, Failure> {
        let run_dir = self.work.join(format!("run-{which}"));
        let shader_cache = self.work.join(format!("shaders-{which}"));
        std::fs::create_dir_all(&shader_cache).or_else(|e| fail(at(&shader_cache)(e), ERROR))?;
        let inv = runner::pass_invocation(
            self.platform,
            &PassSpec {
                run_dir: &run_dir,
                view,
                shader_cache: &shader_cache,
                shader_replace: self.shader_replace.as_deref(),
                count: self.o.count,
                skip: self.o.skip,
                kind: self.o.kind,
                threads: self.o.threads,
                driver_cache: self.o.driver_cache,
                driver_dir,
            },
        );
        let result = execute(&inv);
        // Each pass is a process of its own, as each start of the game is.
        if let Platform::Wine(wine) = self.platform {
            end_wineserver(wine);
        }
        let (status, stdout, stderr) = result?;
        judge_pass(
            which,
            status.success().then_some(()).ok_or(status),
            &stdout,
            &stderr,
        )
        .or_else(|message| fail(message, ERROR))
    }

    /// A fresh store, and passes on it: the first by `writer`, the others by `reader`.
    fn run(&self, name: &str, writer: &str, reader: &str) -> Result<Run, Failure> {
        let view = self.work.join(format!("view-{name}"));
        make_view(&view, &self.files)
            .or_else(|e| fail(format!("copying the lists: {e}"), ERROR))?;
        let driver_dir = (self.o.driver_cache == DriverCache::Private)
            .then(|| self.work.join(format!("driver-{name}")));
        if let Some(d) = &driver_dir {
            std::fs::create_dir_all(d).or_else(|e| fail(at(d)(e), ERROR))?;
        }
        let mut run = Run::default();
        for i in 0..self.o.passes {
            checkpoint()?;
            let which = if i == 0 { writer } else { reader };
            eprintln!(
                "pipeline-ab: {name} pass {}/{} ({which}) running{}",
                i + 1,
                self.o.passes,
                if i == 0 {
                    ", translating first if this side has not yet"
                } else {
                    ""
                }
            );
            let started = Instant::now();
            let pass = self.pass(which, &view, driver_dir.as_deref())?;
            let s = crate::stats::pass_stats(&pass);
            eprintln!(
                "pipeline-ab: {name} pass {}/{} ({which}): {} made, {} with a blob, {} over \
                 500 ms, sum {} ({} in all)",
                i + 1,
                self.o.passes,
                s.n,
                s.loaded_with_blob,
                s.over_500,
                report::fmt_duration(s.sum_us),
                report::fmt_duration(started.elapsed().as_micros() as u64)
            );
            run.passes.push(pass);
        }
        if !self.o.keep {
            let _ = std::fs::remove_dir_all(&view);
            if let Some(d) = &driver_dir {
                let _ = std::fs::remove_dir_all(d);
            }
        }
        Ok(run)
    }
}

/// Where the bench runs, from the options and the environment.
fn platform(o: &Options, work: &Path) -> Result<Platform, Failure> {
    if cfg!(windows) {
        return Ok(Platform::Windows);
    }
    let proton = o
        .proton
        .clone()
        .or_else(|| std::env::var_os("PROTONPATH").map(PathBuf::from))
        .ok_or_else(|| Failure {
            message: "--proton <dir> is needed (or PROTONPATH): the bench runs under Wine with \
                      that Proton's vkd3d-proton and DXVK dxgi"
                .to_owned(),
            code: ERROR,
        })?;
    for (dll, _) in runner::proton_dlls(&proton) {
        if !dll.is_file() {
            return fail(
                format!("no {} in the Proton at {}", dll.display(), proton.display()),
                ERROR,
            );
        }
    }
    Ok(Platform::Wine(Wine {
        wineserver: runner::wineserver_of(&o.wine),
        wine: o.wine.clone(),
        prefix: work.join("prefix"),
        proton,
    }))
}

fn describe_platform(platform: &Platform) -> String {
    match platform {
        Platform::Windows => {
            "Ran on Windows with its own D3D12; the driver's cache settings do not apply there"
                .to_owned()
        }
        Platform::Wine(w) => format!(
            "Ran under Wine in a prefix of its own, with vkd3d-proton and DXVK's dxgi from {}",
            w.proton.file_name().map_or_else(
                || w.proton.display().to_string(),
                |n| n.to_string_lossy().into_owned()
            )
        ),
    }
}

/// The `LARP_*` variables a run inherits, which larp reads as settings.
fn inherited_settings() -> Vec<String> {
    let mut out: Vec<String> = std::env::vars()
        .filter(|(k, _)| k.starts_with("LARP_") && !k.starts_with("LARP_PIPELINE_AB_"))
        .filter(|(k, _)| k != "LARP_SHADER_REPLACE")
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    out.sort();
    out
}

pub fn run(o: &Options) -> Result<i32, Failure> {
    let started = Instant::now();
    interrupt::install();
    let repo = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    let revs = [
        resolve("base", &o.base, &repo)?,
        resolve("head", &o.head, &repo)?,
    ];
    let same = revs[0].hash == revs[1].hash;
    let files = list_files(&o.pipelines).or_else(|e| fail(format!("--pipelines: {e}"), ERROR))?;
    let shader_replace = match &o.shader_replace {
        Some(dir) if dir.is_dir() => Some(dir.canonicalize().unwrap_or_else(|_| dir.clone())),
        Some(dir) => {
            return fail(
                format!("--shader-replace: {} is not a folder", dir.display()),
                ERROR,
            );
        }
        None => None,
    };
    for exe in [&o.base_exe, &o.head_exe].into_iter().flatten() {
        if !exe.is_file() {
            return fail(format!("no bench at {}", exe.display()), ERROR);
        }
    }

    let work = work_dir("pipeline-ab", o.work.as_deref(), o.keep)
        .or_else(|e| fail(format!("work folder: {e}"), ERROR))?;
    eprintln!("pipeline-ab: working in {}", work.display());
    let platform = platform(o, &work)?;
    let mut cleanup = Cleanup {
        wine: None,
        inner: work::Cleanup {
            repo: repo.clone(),
            work: work.clone(),
            worktrees: Vec::new(),
            keep: o.keep,
        },
    };
    let cache_root = if o.no_cache {
        None
    } else {
        o.cache.clone().or_else(|| default_cache_dir("pipeline-ab"))
    };
    let builder = Builder {
        repo: &repo,
        work: &work,
        target_dir: o.target_dir.clone().unwrap_or_else(|| work.join("target")),
    };

    // The benches: given, kept from an earlier run, or built (once for an A/A).
    let mut exes: Vec<PathBuf> = Vec::new();
    let mut builds: Vec<String> = Vec::new();
    for (i, which) in ["base", "head"].into_iter().enumerate() {
        let rev = &revs[i];
        if let Some(given) = [&o.base_exe, &o.head_exe][i] {
            exes.push(given.clone());
            builds.push("bench given".to_owned());
            continue;
        }
        if i == 1 && same && o.base_exe.is_none() {
            exes.push(exes[0].clone());
            builds.push("the same bench".to_owned());
            continue;
        }
        let args = build_args();
        let entry = cache_root.as_deref().map(|root| {
            Entry::new(
                root,
                "bench",
                overlay::bench_key(
                    |p| git_id(&repo, &rev.hash, p),
                    &args,
                    &overlay::build_env(std::env::vars()),
                ),
                CACHE_KEEP,
            )
        });
        if let Some(kept) = entry.as_ref().and_then(|e| e.file("bench.exe")) {
            eprintln!(
                "pipeline-ab: {}'s bench from the cache ({})",
                rev.label,
                kept.display()
            );
            exes.push(kept);
            builds.push("bench from the cache".to_owned());
            continue;
        }
        let building = Instant::now();
        let exe = builder.build(which, rev, &mut cleanup)?;
        let took = report::fmt_duration(building.elapsed().as_micros() as u64);
        eprintln!("pipeline-ab: built {}'s bench in {took}", rev.label);
        if let Some(entry) = &entry
            && let Err(e) = entry.put("bench.exe", |tmp| std::fs::copy(&exe, tmp).map(drop))
        {
            eprintln!("pipeline-ab: cannot keep {}'s bench: {e}", rev.label);
        }
        exes.push(exe);
        builds.push(format!("bench built in {took}"));
    }

    checkpoint()?;
    if let Platform::Wine(wine) = &platform {
        cleanup.wine = Some(wine.clone());
        eprintln!(
            "pipeline-ab: making a Wine prefix in {}",
            wine.prefix.display()
        );
        make_prefix(wine)?;
    }
    for (i, which) in ["base", "head"].into_iter().enumerate() {
        make_run_dir(&work.join(format!("run-{which}")), &exes[i], &platform)?;
    }
    let settings = inherited_settings();
    if !settings.is_empty() {
        eprintln!(
            "pipeline-ab: the bench inherits these larp settings: {}",
            settings.join(" ")
        );
    }

    let passes = Passes {
        o,
        platform: &platform,
        work: &work,
        files,
        shader_replace,
    };
    let runs_started = Instant::now();
    let mut sides = [
        Side {
            label: revs[0].label.clone(),
            runs: Vec::new(),
        },
        Side {
            label: revs[1].label.clone(),
            runs: Vec::new(),
        },
    ];
    for r in 0..o.repeats {
        // Alternating which side goes first spreads drift (heat, other load) over both.
        let order = if r % 2 == 0 { [0, 1] } else { [1, 0] };
        for i in order {
            let which = ["base", "head"][i];
            let run = passes.run(&format!("{which}-{}", r + 1), which, which)?;
            sides[i].runs.push(run);
        }
    }
    let mut cross = Vec::new();
    if o.cross {
        for r in 0..o.repeats {
            cross.push(passes.run(&format!("cross-{}", r + 1), "base", "head")?);
        }
    }
    let runs_wall_us = runs_started.elapsed().as_micros() as u64;

    let mut runner = describe_platform(&platform);
    if !settings.is_empty() {
        runner.push_str(&format!(
            "; larp settings from the environment: `{}`",
            settings.join(" ")
        ));
    }
    let [base, head] = sides;
    let meta = Meta {
        count: o.count,
        kind: o.kind,
        threads: o.threads,
        passes: o.passes,
        repeats: o.repeats,
        driver_cache: o.driver_cache,
        shader_replace: o.shader_replace.is_some(),
        runner,
        same_revision: same,
        builds: [builds[0].clone(), builds[1].clone()],
        runs_wall_us,
        total_wall_us: started.elapsed().as_micros() as u64,
    };
    println!(
        "{}",
        report::render(&meta, &base, &head, o.cross.then_some(cross.as_slice()))
    );
    eprintln!(
        "pipeline-ab: base {}, head {}; {} in all",
        revs[0].hash,
        revs[1].hash,
        report::fmt_duration(started.elapsed().as_micros() as u64)
    );
    if let Some(limit) = o.fail_if_slow {
        let slow = report::slow_in_last_pass(&head, o.passes);
        if slow.iter().any(|&n| n > limit as u64) {
            eprintln!(
                "pipeline-ab: head's last pass had more than {limit} creations over 500 ms: {slow:?}"
            );
            return Ok(1);
        }
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pipeline-ab-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_view_copies_the_lists_and_never_the_blobs() {
        let dir = temp("lists");
        let owner = dir.join("pipelines");
        std::fs::create_dir_all(owner.join("blobs-0123456789abcdef")).unwrap();
        std::fs::write(owner.join("blobs-0123456789abcdef/x"), "blob").unwrap();
        std::fs::write(owner.join("created-pipelines.bin"), "list").unwrap();
        std::fs::write(owner.join("drawn-pipelines.txt"), "drawn").unwrap();
        let files = list_files(&owner);
        let view = dir.join("view");
        let made = files.as_ref().map(|f| make_view(&view, f));
        let listed: Vec<String> = std::fs::read_dir(&view)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        let list = std::fs::read_to_string(view.join("created-pipelines.bin"));
        std::fs::remove_dir_all(&dir).unwrap();
        made.unwrap().unwrap();
        let mut listed = listed;
        listed.sort();
        assert_eq!(listed, ["created-pipelines.bin", "drawn-pipelines.txt"]);
        assert_eq!(list.unwrap(), "list");
    }

    #[test]
    fn a_folder_without_the_list_is_named() {
        let dir = temp("nolist");
        let e = list_files(&dir).unwrap_err().to_string();
        let missing = list_files(&dir.join("gone")).unwrap_err().to_string();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(e.contains("created-pipelines.bin"), "{e}");
        assert!(missing.contains("gone"), "{missing}");
    }

    /// A list file that cannot be read stops the run, rather than being left out of the copy.
    #[cfg(unix)]
    #[test]
    fn a_broken_link_among_the_lists_is_an_error() {
        let dir = temp("broken");
        std::fs::write(dir.join("created-pipelines.bin"), "list").unwrap();
        let link = dir.join("drawn-pipelines.txt");
        std::os::unix::fs::symlink(dir.join("gone.txt"), &link).unwrap();
        let got = list_files(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        let e = got.expect_err("a broken link is an error").to_string();
        assert!(e.contains(&link.display().to_string()), "{e}");
    }

    /// Held by tests that set the stop flag or run a child (which looks at it), so one test's stop
    /// is not another's.
    static STOP_FLAG: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn builds_use_the_revisions_lock_file_and_build_windows_tests() {
        let args = build_args();
        assert!(args.contains(&"--locked"));
        assert!(args.contains(&"--no-run") && args.contains(&"--lib"));
        assert!(args.windows(2).any(|w| w == ["-p", "larp-gpu"]));
        if !cfg!(windows) {
            assert!(
                args.windows(2)
                    .any(|w| w == ["--target", "x86_64-pc-windows-msvc"])
            );
        }
    }

    const GOOD: &str = "PIPELINE-AB-PICKED listed=1 matching=1 picked=1 compute=1\n\
        PIPELINE-AB-MADE us=5 ok=1 kind=compute samplers=0 key=00\n\
        PIPELINE-AB-RESULT loaded_with_blob=1 made_without_blob=0 wall_us=5 threads=1 writes_left=0\n";

    /// A bench that fails fails the run, result line or not, and the error carries its output.
    #[test]
    fn a_bench_that_fails_fails_the_run() {
        let ok: Result<(), &str> = Ok(());
        assert!(
            judge_pass("base", ok, GOOD.as_bytes(), b"").is_ok(),
            "positive control"
        );
        let e = judge_pass(
            "head",
            Err("exit status: 101"),
            GOOD.as_bytes(),
            b"panicked at x\n",
        )
        .unwrap_err();
        assert!(
            e.starts_with("head's bench: the bench failed (exit status: 101)"),
            "{e}"
        );
        assert!(e.ends_with("panicked at x"), "{e}");
        let e = judge_pass("base", ok, b"running 1 test\n", b"").unwrap_err();
        assert!(e.contains("no result line"), "{e}");
        let e = judge_pass(
            "base",
            Err("exit status: 101"),
            b"",
            b"called `Option::unwrap()`: a D3D12 device",
        )
        .unwrap_err();
        assert!(e.contains("VK_EXT_headless_surface"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_gives_its_status_and_output() {
        let _flag = STOP_FLAG.lock().unwrap_or_else(|e| e.into_inner());
        let sh = Invocation {
            program: "sh".into(),
            args: vec!["-c".into(), "echo out; echo err >&2; exit 3".into()],
            env: Vec::new(),
            unset: Vec::new(),
            dir: std::env::temp_dir(),
        };
        let (status, out, err) = execute(&sh).ok().unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!((&out[..], &err[..]), (&b"out\n"[..], &b"err\n"[..]));
        assert_eq!(
            tail(b"a\n\nb\nc\n", 2),
            "b\n    c",
            "the last lines, blank ones left out"
        );
    }

    #[test]
    fn labels_are_short_and_say_what_was_asked() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        let head = git(repo, &["rev-parse", "HEAD"]).ok().unwrap();
        assert_eq!(resolve("base", &head, repo).ok().unwrap().label, head[..10]);
        assert_eq!(
            resolve("base", &head[..8], repo).ok().unwrap().label,
            head[..10]
        );
        let named = resolve("base", "HEAD", repo).ok().unwrap();
        assert_eq!(named.label, format!("HEAD ({})", &head[..10]));
        let e = resolve("head", "no-such-revision-here", repo)
            .err()
            .unwrap();
        assert!(e.message.contains("no-such-revision-here"), "{}", e.message);
    }
}
