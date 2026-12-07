//! One comparison, start to end: build both revisions, run them, report.
//! The decisions are in the other modules; this is the process and file handling around them.

use std::fmt::Display;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::cache::{self, InputFile, KeyParts, Pass};
use crate::command::{self, Invocation, Options, RunSpec};
use crate::key::{self, Decision, Tree};
use crate::listing::{Listing, parse_listing};
use crate::plan::{self, Selection};
use crate::report::{self, Meta, RunData, Side};

/// A reason to stop, and the exit status for it.
pub struct Failure {
    pub message: String,
    pub code: i32,
}

fn fail<T>(message: impl Display, code: i32) -> Result<T, Failure> {
    Err(Failure {
        message: message.to_string(),
        code,
    })
}

/// Exit status for a revision that does not build, which `git bisect run` reads as "skip".
const BUILD_FAILED: i32 = 125;
const ERROR: i32 = 2;
/// What a shell reports for a run stopped by Ctrl-C.
const INTERRUPTED: i32 = 130;

/// Stopping on SIGINT, SIGTERM and SIGHUP without leaving worktrees and children behind: the
/// handler only says so, and the tool looks at it between steps and while it waits for a child.
/// A second signal does not wait: it kills the running child's group and exits at once (leaving
/// the worktrees to `git worktree prune`).
mod interrupt {
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    static REQUESTED: AtomicBool = AtomicBool::new(false);
    /// The process group of the child running now, 0 for none.
    static CHILD_GROUP: AtomicI32 = AtomicI32::new(0);

    pub fn requested() -> bool {
        REQUESTED.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn set(on: bool) {
        REQUESTED.store(on, Ordering::SeqCst);
    }

    #[cfg(unix)]
    mod sys {
        unsafe extern "C" {
            pub fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
            pub fn kill(pid: i32, sig: i32) -> i32;
            pub fn _exit(status: i32) -> !;
        }
    }

    #[cfg(unix)]
    extern "C" fn on_signal(_: i32) {
        if REQUESTED.swap(true, Ordering::SeqCst) {
            let group = CHILD_GROUP.load(Ordering::SeqCst);
            // SAFETY: kill and _exit are async-signal-safe; the group is one this tool made.
            unsafe {
                if group > 0 {
                    sys::kill(-group, 9);
                }
                sys::_exit(super::INTERRUPTED)
            }
        }
    }

    #[cfg(unix)]
    pub fn install() {
        for signum in [1, 2, 15] {
            // SAFETY: the handler only touches atomics and makes async-signal-safe calls.
            unsafe { sys::signal(signum, on_signal) };
        }
    }

    #[cfg(not(unix))]
    pub fn install() {}

    /// `child` is the one a second signal kills, until `forget`.
    pub fn watch(child: &Child) {
        CHILD_GROUP.store(child.id() as i32, Ordering::SeqCst);
    }

    pub fn forget() {
        CHILD_GROUP.store(0, Ordering::SeqCst);
    }

    /// Children run in a process group of their own (so Ctrl-C reaches this tool alone, which
    /// then ends them): kill the whole group, build tools and all.
    pub fn terminate(child: &mut Child) {
        #[cfg(unix)]
        {
            // SAFETY: plain system call on the group this tool made.
            unsafe { sys::kill(-(child.id() as i32), 9) };
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Stops between steps once the tool is told to.
fn checkpoint() -> Result<(), Failure> {
    if interrupt::requested() {
        return fail("interrupted", INTERRUPTED);
    }
    Ok(())
}

fn spawn(cmd: &mut Command) -> std::io::Result<Child> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    let child = cmd.spawn()?;
    interrupt::watch(&child);
    Ok(child)
}

/// Waits for `child`, ending it (and returning the interruption) when this tool is told to stop.
fn wait(child: &mut Child) -> Result<ExitStatus, Failure> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                interrupt::forget();
                return Ok(status);
            }
            Ok(None) => {}
            Err(e) => return fail(format!("waiting for a command: {e}"), ERROR),
        }
        if interrupt::requested() {
            interrupt::terminate(child);
            interrupt::forget();
            return fail("interrupted", INTERRUPTED);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String, Failure> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .or_else(|e| fail(format!("cannot run git: {e}"), ERROR))?;
    if !out.status.success() {
        return fail(
            format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            ERROR,
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A revision: how the report names it, and its commit.
struct Revision {
    label: String,
    hash: String,
}

/// Removes what a session made, unless asked to keep it.
struct Cleanup {
    repo: PathBuf,
    /// The session's own folder (`work_dir`): removed whole.
    work: PathBuf,
    worktrees: Vec<PathBuf>,
    keep: bool,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        for wt in &self.worktrees {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&self.repo)
                .args(["worktree", "remove", "--force"])
                .arg(wt)
                .output();
        }
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

/// The folder a session puts its worktrees, builds and files in. With `--keep` and `--work`,
/// the given folder itself, so the next such run builds incrementally (nothing is removed).
/// Otherwise a new folder of this session's own in it (or in the temp folder), which the
/// cleanup removes whole: what else is in the work folder is never touched.
fn work_dir(given: Option<&Path>, keep: bool) -> std::io::Result<PathBuf> {
    let dir = match given {
        Some(work) if keep => {
            std::fs::create_dir_all(work)?;
            work.to_owned()
        }
        _ => {
            let parent = given.map_or_else(std::env::temp_dir, Path::to_owned);
            std::fs::create_dir_all(&parent)?;
            let nanos = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = parent.join(format!("translate-ab-{}-{nanos}", std::process::id()));
            // Fails if it is there: the folder is this session's alone.
            std::fs::create_dir(&dir)?;
            dir
        }
    };
    Ok(dir.canonicalize().unwrap_or(dir))
}

/// The executable a build leaves in the target folder.
fn exe_file() -> &'static str {
    if cfg!(windows) {
        "translate-native.exe"
    } else {
        "translate-native"
    }
}

fn resolve(which: &str, rev: &str, repo: &Path) -> Result<Revision, Failure> {
    let hash = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .or_else(|_| {
        fail(
            format!("{which} revision {rev:?} is not a commit here"),
            ERROR,
        )
    })?;
    let short = &hash[..hash.len().min(10)];
    let label = if rev.starts_with(short) {
        rev.to_owned()
    } else {
        format!("{rev} ({short})")
    };
    Ok(Revision { label, hash })
}

/// How a revision's `translate-native` is built, from its worktree.
const BUILD_ARGS: [&str; 7] = [
    "build",
    "--release",
    "--locked",
    "--bin",
    "translate-native",
    "--manifest-path",
    "tools/translate-ab/Cargo.toml",
];

/// The target folder of one side's builds.
fn target_dir(work: &Path, which: &str) -> PathBuf {
    work.join(format!("target-{which}"))
}

/// Everything building needs, shared by the two revisions.
struct Builder<'a> {
    repo: &'a Path,
    work: &'a Path,
}

impl Builder<'_> {
    /// Builds the revision in a worktree of its own, into its side's target folder (with
    /// `--keep` a later run's build is incremental), and copies the executable out of it.
    fn build(
        &self,
        which: &str,
        rev: &Revision,
        cleanup: &mut Cleanup,
    ) -> Result<PathBuf, Failure> {
        checkpoint()?;
        let work = self.work;
        let worktree = work.join(format!("{which}-wt"));
        let target_dir = target_dir(work, which);
        eprintln!(
            "translate-ab: building {} in {}",
            rev.label,
            worktree.display()
        );
        if worktree.exists() {
            git(&worktree, &["checkout", "-q", "--detach", &rev.hash])?;
        } else {
            git(
                self.repo,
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
        checkpoint()?;
        let mut cmd = Command::new("cargo");
        cmd.args(BUILD_ARGS);
        cmd.arg("--target-dir")
            .arg(&target_dir)
            .current_dir(&worktree)
            // Build output is progress, not the report.
            .stdout(Stdio::from(std::io::stderr()))
            .stdin(Stdio::null());
        let mut child =
            spawn(&mut cmd).or_else(|e| fail(format!("cannot run cargo: {e}"), ERROR))?;
        let status = wait(&mut child)?;
        if !status.success() {
            return fail(
                format!("{} does not build ({status})", rev.label),
                BUILD_FAILED,
            );
        }
        let name = exe_file();
        let built = target_dir.join("release").join(name);
        let exe = work.join(format!("{which}-{name}"));
        std::fs::copy(&built, &exe).or_else(|e| {
            fail(
                format!("no translate-native at {}: {e}", built.display()),
                ERROR,
            )
        })?;
        Ok(exe)
    }
}

/// The folder translate-ab keeps its cache in.
fn default_cache_dir() -> Option<PathBuf> {
    let var = |n: &str| {
        std::env::var_os(n)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    var("XDG_CACHE_HOME")
        .or_else(|| var("HOME").map(|h| h.join(".cache")))
        .or_else(|| var("LOCALAPPDATA"))
        .map(|d| d.join("translate-ab"))
}

/// Every file under the given paths, with a digest of its bytes. Links in folders are followed
/// only to files, and a path that cannot be read is an error naming it, as `translate-native`
/// reads them.
fn input_files(paths: &[PathBuf]) -> std::io::Result<Vec<InputFile>> {
    fn walk(p: &Path, meta: std::fs::Metadata, out: &mut Vec<InputFile>) -> std::io::Result<()> {
        if meta.is_dir() {
            for entry in std::fs::read_dir(p).map_err(at(p))? {
                let path = entry.map_err(at(p))?.path();
                let mut meta = std::fs::symlink_metadata(&path).map_err(at(&path))?;
                if meta.is_symlink() {
                    let target = std::fs::metadata(&path).map_err(at(&path))?;
                    if !target.is_file() {
                        continue;
                    }
                    meta = target;
                }
                walk(&path, meta, out)?;
            }
        } else if meta.is_file() {
            let mut hasher = blake3::Hasher::new();
            let file = std::fs::File::open(p).map_err(at(p))?;
            hasher.update_reader(file).map_err(at(p))?;
            out.push(InputFile {
                path: p.display().to_string(),
                digest: hasher.finalize().to_hex().to_string(),
            });
        }
        Ok(())
    }
    /// The error, with the path it was met at.
    fn at(path: &Path) -> impl FnOnce(std::io::Error) -> std::io::Error + '_ {
        move |e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display()))
    }
    let mut out = Vec::new();
    for p in paths {
        walk(p, std::fs::metadata(p).map_err(at(p))?, &mut out)?;
    }
    Ok(out)
}

/// The variables larp and its build see that the tool does not set itself.
fn inherited_env() -> Vec<(String, String)> {
    std::env::vars()
        .filter(|(k, _)| k.starts_with("LARP_") || k == "RUSTFLAGS")
        .filter(|(k, _)| k != "LARP_SHADER_REPLACE" && k != "LARP_HOST_MAX_WAVE")
        .collect()
}

/// How many entries of each kind (passes, executables) the cache keeps: the ones used last.
const CACHE_KEEP: usize = 20;

/// A folder of the cache, with the text that says what it is for.
struct Entry {
    root: PathBuf,
    prefix: String,
    dir: PathBuf,
    key: String,
}

impl Entry {
    fn new(root: &Path, prefix: &str, key: String) -> Entry {
        Entry {
            root: root.to_owned(),
            prefix: prefix.to_owned(),
            dir: root.join(format!("{prefix}-{}", cache::entry_name(&key))),
            key,
        }
    }

    /// The entry's file, if it is there and the entry is for this key; marks the entry used.
    fn file(&self, name: &str) -> Option<PathBuf> {
        let key_file = self.dir.join("key.txt");
        let stored = std::fs::read_to_string(&key_file).ok()?;
        let file = self.dir.join(name);
        let hit = stored == self.key && file.is_file();
        if hit {
            let _ = std::fs::File::options()
                .write(true)
                .open(&key_file)
                .and_then(|f| f.set_modified(std::time::SystemTime::now()));
        }
        hit.then_some(file)
    }

    /// Writes the entry's file, under a name of its own until it is whole.
    fn put(
        &self,
        name: &str,
        write: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.dir.join("key.txt"), &self.key)?;
        let tmp = self.dir.join(format!("{name}.partial"));
        write(&tmp)?;
        std::fs::rename(tmp, self.dir.join(name))?;
        trim(&self.root, &self.prefix, CACHE_KEEP);
        Ok(())
    }
}

/// The names of the entries to remove so that `keep` are left: all but the last used.
fn to_trim(mut entries: Vec<(String, std::time::SystemTime)>, keep: usize) -> Vec<String> {
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    entries
        .into_iter()
        .skip(keep)
        .map(|(name, _)| name)
        .collect()
}

/// Removes the cache's `prefix` entries beyond the `keep` used last (by their key file's time).
fn trim(root: &Path, prefix: &str, keep: usize) {
    let entries = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            name.strip_prefix(prefix)?.strip_prefix('-')?;
            let used = std::fs::metadata(e.path().join("key.txt"))
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            Some((name, used))
        })
        .collect();
    for name in to_trim(entries, keep) {
        let _ = std::fs::remove_dir_all(root.join(name));
    }
}

/// Reads a child's output on a thread of its own, so a full pipe never stops the child.
fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// One translate-native run: how long it took and what it listed.
fn execute(inv: &Invocation) -> Result<(u64, Listing), Failure> {
    checkpoint()?;
    let mut cmd = Command::new(&inv.program);
    cmd.args(&inv.args)
        .envs(inv.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for k in &inv.unset {
        cmd.env_remove(k);
    }
    let started = Instant::now();
    let mut child =
        spawn(&mut cmd).or_else(|e| fail(format!("cannot run {}: {e}", inv.program), ERROR))?;
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let status = wait(&mut child)?;
    let wall_us = started.elapsed().as_micros() as u64;
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let listing = parse_listing(&String::from_utf8_lossy(&stdout));
    // A failed run's listing is not the whole pass, summary or not.
    let problem = if !status.success() {
        "failed"
    } else if listing.counts.is_none() {
        "printed no summary"
    } else {
        return Ok((wall_us, listing));
    };
    let err = String::from_utf8_lossy(&stderr);
    let tail: Vec<&str> = err.lines().rev().take(5).collect();
    fail(
        format!(
            "translate-native {problem} ({status}); stderr ends: {}",
            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
        ),
        ERROR,
    )
}

/// Writes the container hashes of the selected programs, as one side's pass lists them, for
/// `translate-native --only`; how many there are.
fn write_only(path: &Path, pass: &Pass, selection: &Selection) -> Result<usize, Failure> {
    let hashes: Vec<&str> = selection
        .all()
        .iter()
        .filter_map(|k| pass.listing.containers.get(k).map(String::as_str))
        .collect();
    let mut text = hashes.join("\n");
    text.push('\n');
    std::fs::write(path, text).or_else(|e| fail(format!("{}: {e}", path.display()), ERROR))?;
    Ok(hashes.len())
}

/// A revision's files, from git.
struct GitTree<'a> {
    repo: &'a Path,
    rev: &'a str,
}

impl Tree for GitTree<'_> {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.repo)
            .args(["show", &format!("{}:{path}", self.rev)])
            .output()
            .ok()?;
        out.status.success().then_some(out.stdout)
    }

    fn list(&self, dir: &str) -> Vec<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.repo)
            .args(["ls-tree", "-r", "--name-only", self.rev, "--", dir])
            .output();
        match out {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        }
    }

    fn id(&self, path: &str) -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(self.repo)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{}:{path}", self.rev),
            ])
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
}

/// The executables of the two revisions: given, kept from an earlier run (by what the revision
/// translates by), or built on first use.
struct Exes<'a> {
    builder: Builder<'a>,
    cache_root: Option<&'a Path>,
    revs: [&'a Revision; 2],
    keys: [&'a str; 2],
    engines: [&'a str; 2],
    given: [Option<&'a PathBuf>; 2],
    built: [Option<PathBuf>; 2],
}

impl Exes<'_> {
    fn get(&mut self, i: usize, cleanup: &mut Cleanup) -> Result<PathBuf, Failure> {
        if let Some(exe) = &self.built[i] {
            return Ok(exe.clone());
        }
        let which = ["base", "head"][i];
        let exe = if let Some(given) = self.given[i] {
            given.clone()
        } else {
            let exe_file = exe_file();
            let entry = self.cache_root.map(|root| {
                Entry::new(
                    root,
                    "exe",
                    format!(
                        "translate-ab translate-native\ntranslation {}\nengine {}\nrustflags {}\n",
                        self.keys[i],
                        self.engines[i],
                        std::env::var("RUSTFLAGS").unwrap_or_default()
                    ),
                )
            });
            match entry.as_ref().and_then(|e| e.file(exe_file)) {
                Some(kept) => {
                    eprintln!(
                        "translate-ab: {which} translate-native from the cache ({})",
                        kept.display()
                    );
                    kept
                }
                None => {
                    let built = self.builder.build(which, self.revs[i], cleanup)?;
                    if let Some(entry) = &entry
                        && let Err(e) =
                            entry.put(exe_file, |tmp| std::fs::copy(&built, tmp).map(drop))
                    {
                        eprintln!("translate-ab: cannot keep the {which} translate-native: {e}");
                    }
                    built
                }
            }
        };
        self.built[i] = Some(exe.clone());
        Ok(exe)
    }
}

pub fn run(o: &Options) -> Result<i32, Failure> {
    let started = Instant::now();
    interrupt::install();
    let repo = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    let (base_rev, head_rev) = (
        resolve("base", &o.base, &repo)?,
        resolve("head", &o.head, &repo)?,
    );
    // What each revision translates by and is built from, from its files: no build needed to
    // know it.
    let keys = [&base_rev, &head_rev].map(|r| {
        let tree = GitTree {
            repo: &repo,
            rev: &r.hash,
        };
        key::Keys {
            translation: key::key_or_commit(key::translation_key(&tree), &r.hash),
            build: key::build_key(&tree),
        }
    });
    if o.base_exe.is_none()
        && o.head_exe.is_none()
        && let Decision::Unchanged(k) = key::decide(&keys[0], &keys[1])
    {
        println!(
            "### translate-ab: `{}` -> `{}`\n\ntranslation unchanged (same shader key {k}, \
             same build inputs)",
            base_rev.label, head_rev.label
        );
        eprintln!(
            "translate-ab: translation unchanged (same shader key {k}, same build inputs); \
             nothing built or run"
        );
        return Ok(0);
    }
    let work = work_dir(o.work.as_deref(), o.keep)
        .or_else(|e| fail(format!("work folder: {e}"), ERROR))?;
    eprintln!("translate-ab: working in {}", work.display());
    let mut cleanup = Cleanup {
        repo: repo.clone(),
        work: work.clone(),
        worktrees: Vec::new(),
        keep: o.keep,
    };
    let paths: Vec<PathBuf> = o
        .paths
        .iter()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()))
        .collect();
    let cache_root = if o.no_cache {
        None
    } else {
        o.cache.clone().or_else(default_cache_dir)
    };
    let inputs = input_files(&paths).or_else(|e| fail(format!("shader files: {e}"), ERROR))?;
    // The translator that makes a pass is the revision's own tools/translate-ab, built from its
    // crates.
    let mut engines = Vec::new();
    for (r, given) in [(&base_rev, &o.base_exe), (&head_rev, &o.head_exe)] {
        let digest = key::engine_digest(&GitTree {
            repo: &repo,
            rev: &r.hash,
        });
        match digest {
            Some(d) => engines.push(d),
            None if given.is_some() => engines.push(String::new()),
            None => {
                return fail(
                    format!(
                        "{} has no tools/translate-ab: base the branch on a newer main",
                        r.label
                    ),
                    ERROR,
                );
            }
        }
    }
    let mut exes = Exes {
        builder: Builder {
            repo: &repo,
            work: &work,
        },
        cache_root: cache_root.as_deref(),
        revs: [&base_rev, &head_rev],
        keys: [&keys[0].translation, &keys[1].translation],
        engines: [&engines[0], &engines[1]],
        given: [o.base_exe.as_ref(), o.head_exe.as_ref()],
        built: [None, None],
    };

    let mut slower = false;
    for &host in &o.hosts {
        checkpoint()?;
        let spec = |exe: &Path, only: Option<PathBuf>, jobs: Option<usize>| RunSpec {
            exe: exe.to_owned(),
            paths: paths.clone(),
            host,
            jobs,
            only,
        };
        // A side's full pass: from the cache, else run (and kept). A pass of a given
        // executable is not cached: nothing says what it was built from.
        let mut full_pass = |i: usize, cleanup: &mut Cleanup| -> Result<(Pass, bool), Failure> {
            let rev = [&base_rev, &head_rev][i];
            let entry = cache_root
                .as_deref()
                .filter(|_| [o.base_exe.as_ref(), o.head_exe.as_ref()][i].is_none())
                .map(|root| {
                    Entry::new(
                        root,
                        "pass",
                        cache::key_text(&KeyParts {
                            translation: keys[i].translation.clone(),
                            host: host.name().to_owned(),
                            env: inherited_env(),
                            inputs: inputs.clone(),
                            jobs: o.jobs,
                            engine: engines[i].clone(),
                        }),
                    )
                });
            let kept = entry
                .as_ref()
                .and_then(|e| e.file("pass.txt"))
                .and_then(|f| std::fs::read_to_string(f).ok())
                .and_then(|text| cache::decode(&text).ok());
            if let Some(pass) = kept {
                eprintln!("translate-ab: full pass of {} from the cache", rev.label);
                return Ok((pass, true));
            }
            let exe = exes.get(i, cleanup)?;
            eprintln!("translate-ab: full pass of {} ({})", rev.label, host.name());
            let (wall_us, listing) =
                execute(&command::translate_invocation(&spec(&exe, None, o.jobs)))?;
            let pass = Pass { wall_us, listing };
            if let Some(entry) = &entry {
                let text = cache::encode(&pass);
                if let Err(e) = entry.put("pass.txt", |tmp| std::fs::write(tmp, text)) {
                    eprintln!("translate-ab: cannot keep the pass: {e}");
                }
            }
            Ok((pass, false))
        };
        let (base_pass, base_cached) = full_pass(0, &mut cleanup)?;
        let (head_pass, head_cached) = full_pass(1, &mut cleanup)?;

        let selection = plan::select(
            &base_pass.listing,
            &head_pass.listing,
            &plan::Params {
                sample: o.sample,
                seed: o.seed,
                max_changed: o.max_timed,
                ..plan::Params::default()
            },
        );
        let mut sides = [
            Side {
                rev: base_rev.label.clone(),
                pass: base_pass,
                cached: base_cached,
                runs: Vec::new(),
            },
            Side {
                rev: head_rev.label.clone(),
                pass: head_pass,
                cached: head_cached,
                runs: Vec::new(),
            },
        ];
        let mut onlys = Vec::new();
        if o.time {
            for (side, name) in sides.iter().zip(["base", "head"]) {
                let path = work.join(format!("only-{name}-{}.txt", host.name()));
                let n = write_only(&path, &side.pass, &selection)?;
                onlys.push((path, n));
            }
        }
        let mut timed_wall_us = 0;
        if o.time && onlys.iter().all(|(_, n)| *n > 0) {
            let order = command::schedule(o.runs);
            for (n, which) in order.iter().enumerate() {
                let i = usize::from(*which == command::Side::Head);
                eprintln!(
                    "translate-ab: timed run {}/{} of {} ({} programs, {})",
                    n + 1,
                    order.len(),
                    sides[i].rev,
                    onlys[i].1,
                    host.name()
                );
                let exe = exes.get(i, &mut cleanup)?;
                let (wall_us, listing) = execute(&command::translate_invocation(&spec(
                    &exe,
                    Some(onlys[i].0.clone()),
                    Some(o.bench_jobs),
                )))?;
                timed_wall_us += wall_us;
                sides[i].runs.push(RunData {
                    times: listing.times,
                });
            }
        }
        let [base, head] = sides;
        let meta = Meta {
            host: host.describe().to_owned(),
            jobs: o.jobs,
            seed: o.seed,
            bench_jobs: o.bench_jobs,
            time: o.time,
            total_wall_us: started.elapsed().as_micros() as u64,
            timed_wall_us,
        };
        println!("{}", report::render(&meta, &base, &head, &selection));
        if let Some(limit) = o.fail_if_slower
            && let (Some(b), Some(h)) = report::judged(&base, &head, &selection)
            && report::slower_than(b, h, limit)
        {
            eprintln!(
                "translate-ab: head is slower than base by {} (limit {}) on host {}: {} vs {} \
                 for the picked programs",
                report::fmt_pct(report::pct_tenths(b.median, h.median)),
                report::fmt_pct(limit),
                host.name(),
                report::fmt_duration(h.median),
                report::fmt_duration(b.median),
            );
            slower = true;
        }
    }
    eprintln!(
        "translate-ab: base {}, head {}; {} in all",
        base_rev.hash,
        head_rev.hash,
        report::fmt_duration(started.elapsed().as_micros() as u64)
    );
    Ok(i32::from(slower))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_files_do_not_follow_links_in_folders() {
        let dir = std::env::temp_dir().join(format!("translate-ab-inputs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/a.bin"), [1, 2]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&dir, dir.join("sub/up")).unwrap();
        let got = input_files(std::slice::from_ref(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        let got = got.unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].path.as_str(), got[0].digest.as_str()),
            (
                dir.join("sub").join("a.bin").to_str().unwrap(),
                blake3::hash(&[1, 2]).to_hex().as_str()
            )
        );
    }

    /// A translate-native that fails fails the run, summary or not: what it printed is not the
    /// whole pass.
    #[cfg(unix)]
    #[test]
    fn a_translate_native_that_fails_fails_the_run() {
        let _flag = STOP_FLAG.lock().unwrap_or_else(|e| e.into_inner());
        let sh = |script: &str| Invocation {
            program: "sh".into(),
            args: vec!["-c".into(), script.into()],
            env: Vec::new(),
            unset: Vec::new(),
        };
        let summary = "echo 'programs     0 translated of 0 (0 IR instructions)'";
        assert!(execute(&sh(summary)).is_ok(), "positive control");
        for script in [
            format!("{summary}; echo 'translate-native: shaders.bin: denied' >&2; exit 2"),
            "echo 'translate-native: shaders.bin: denied' >&2; exit 2".to_owned(),
        ] {
            match execute(&sh(&script)) {
                Ok(_) => panic!("{script}: the run went on"),
                Err(f) => {
                    assert_eq!(f.code, ERROR, "{script}: {}", f.message);
                    assert!(f.message.contains("shaders.bin: denied"), "{}", f.message);
                }
            }
        }
    }

    /// The key reads the inputs as translate-native does: a link in a folder that leads nowhere is
    /// an error in both, or a cached pass would hide what an uncached run stops at.
    #[cfg(unix)]
    #[test]
    fn input_files_stop_at_a_broken_link() {
        let dir = std::env::temp_dir().join(format!("translate-ab-broken-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("shaders.bin");
        std::os::unix::fs::symlink(dir.join("gone.bin"), &link).unwrap();
        let got = input_files(std::slice::from_ref(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        let e = got.expect_err("a broken link is an error");
        assert!(e.to_string().contains(&link.display().to_string()), "{e}");
    }

    #[test]
    fn the_cache_keeps_the_entries_used_last() {
        let at = |s: u64| UNIX_EPOCH + Duration::from_secs(s);
        let entries = vec![
            ("pass-b".to_owned(), at(30)),
            ("pass-a".to_owned(), at(10)),
            ("pass-c".to_owned(), at(20)),
        ];
        assert_eq!(to_trim(entries.clone(), 2), ["pass-a"]);
        assert_eq!(to_trim(entries.clone(), 3), Vec::<String>::new());
        assert_eq!(to_trim(entries, 0).len(), 3);
    }

    #[test]
    fn trimming_removes_old_entries_of_one_kind_only() {
        let root = std::env::temp_dir().join(format!("translate-ab-trim-{}", std::process::id()));
        let entries: Vec<Entry> = (0..3)
            .map(|i| Entry::new(&root, "pass", format!("key {i}")))
            .collect();
        for (i, e) in entries.iter().enumerate() {
            e.put("pass.txt", |tmp| std::fs::write(tmp, "x")).unwrap();
            std::fs::File::options()
                .write(true)
                .open(e.dir.join("key.txt"))
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs(100 + i as u64))
                .unwrap();
        }
        let exe = Entry::new(&root, "exe", "key exe".into());
        exe.put("x", |tmp| std::fs::write(tmp, "x")).unwrap();
        // Using the oldest pass makes it the newest.
        assert!(entries[0].file("pass.txt").is_some());
        trim(&root, "pass", 2);
        let kept = [&entries[0], &entries[1], &entries[2], &exe].map(|e| e.dir.exists());
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(kept, [true, false, true, true]);
    }

    /// Held by tests that set the stop flag or run a child (which looks at it), so one test's stop
    /// is not another's.
    static STOP_FLAG: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_stop_is_noticed_between_steps() {
        let _flag = STOP_FLAG.lock().unwrap_or_else(|e| e.into_inner());
        assert!(checkpoint().is_ok());
        interrupt::set(true);
        let stopped = checkpoint();
        interrupt::set(false);
        assert_eq!(stopped.err().map(|f| f.code), Some(INTERRUPTED));
    }

    #[test]
    fn each_side_builds_into_a_target_folder_of_its_own() {
        let work = Path::new("/w");
        assert_ne!(target_dir(work, "base"), target_dir(work, "head"));
        assert!(target_dir(work, "base").starts_with(work));
    }

    #[test]
    fn builds_use_the_revisions_lock_file_as_it_is() {
        assert!(BUILD_ARGS.contains(&"--locked"));
    }

    #[test]
    fn the_key_changes_with_a_files_bytes_alone() {
        let dir = std::env::temp_dir().join(format!("translate-ab-bytes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("shaders.bin");
        std::fs::write(&file, b"aaaa").unwrap();
        let key = || {
            cache::key_text(&KeyParts {
                inputs: input_files(std::slice::from_ref(&file)).unwrap(),
                ..KeyParts::default()
            })
        };
        let before = key();
        let mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
        std::fs::write(&file, b"bbbb").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let meta = std::fs::metadata(&file).unwrap();
        let after = key();
        std::fs::remove_dir_all(&dir).unwrap();
        // Only the bytes differ (positive control: size and time are as they were).
        assert_eq!((meta.len(), meta.modified().unwrap()), (4, mtime));
        assert_ne!(before, after);
    }

    #[test]
    fn cleanup_leaves_what_was_in_the_work_folder() {
        let parent = std::env::temp_dir().join(format!("translate-ab-own-{}", std::process::id()));
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(parent.join("base-user.txt"), "mine").unwrap();
        let dir = work_dir(Some(&parent), false).unwrap();
        std::fs::write(dir.join("base-translate-native"), "ours").unwrap();
        std::fs::create_dir_all(target_dir(&dir, "base").join("release")).unwrap();
        drop(Cleanup {
            repo: dir.clone(),
            work: dir.clone(),
            worktrees: Vec::new(),
            keep: false,
        });
        let user = parent.join("base-user.txt").exists();
        let ours = dir.join("base-translate-native").exists() || target_dir(&dir, "base").exists();
        let _ = std::fs::remove_dir_all(&parent);
        // What this run made is gone (positive control: cleanup ran).
        assert!(!ours);
        assert!(user, "the user's base-user.txt was removed");
    }

    #[test]
    fn each_session_has_a_folder_of_its_own_unless_kept() {
        let parent = std::env::temp_dir().join(format!("translate-ab-dirs-{}", std::process::id()));
        let a = work_dir(Some(&parent), false).unwrap();
        let b = work_dir(Some(&parent), false).unwrap();
        let kept = work_dir(Some(&parent), true).unwrap();
        let parent = parent.canonicalize().unwrap();
        std::fs::remove_dir_all(&parent).unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(&parent) && a != parent, "{}", a.display());
        assert_eq!(kept, parent);
    }
}
