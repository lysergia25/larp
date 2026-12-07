//! The command lines this tool runs and the one it is given.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    /// Waves of 32 lanes at most (`LARP_HOST_MAX_WAVE=32`), as on NVIDIA.
    Nvidia,
    /// No cap on the waves' lanes (`LARP_HOST_MAX_WAVE` unset): the 64-lane waves of AMD.
    Amd,
}

impl Host {
    pub fn name(self) -> &'static str {
        match self {
            Host::Nvidia => "nvidia",
            Host::Amd => "amd",
        }
    }

    /// As the report says it.
    pub fn describe(self) -> &'static str {
        match self {
            Host::Nvidia => "nvidia (LARP_HOST_MAX_WAVE=32)",
            Host::Amd => "amd (LARP_HOST_MAX_WAVE unset: no 32-lane cap)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Base,
    Head,
}

/// Base and head, in the order one round runs them; rounds alternate.
pub fn schedule(rounds: usize) -> Vec<Side> {
    (0..rounds)
        .flat_map(|i| {
            if i % 2 == 0 {
                [Side::Base, Side::Head]
            } else {
                [Side::Head, Side::Base]
            }
        })
        .collect()
}

/// One `translate-native` run.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub exe: PathBuf,
    pub paths: Vec<PathBuf>,
    pub host: Host,
    pub jobs: Option<usize>,
    /// Translate only the containers this file lists (`--only`).
    pub only: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Variables the run must not inherit.
    pub unset: Vec<String>,
}

/// `translate-native --list` as the tool runs it: the host profile as a variable.
pub fn translate_invocation(spec: &RunSpec) -> Invocation {
    let mut args = vec!["--list".to_owned()];
    if let Some(j) = spec.jobs {
        args.extend(["--jobs".to_owned(), j.to_string()]);
    }
    if let Some(only) = &spec.only {
        args.extend(["--only".to_owned(), only.display().to_string()]);
    }
    args.extend(spec.paths.iter().map(|p| p.display().to_string()));
    let mut env = Vec::new();
    let mut unset = Vec::new();
    match spec.host {
        Host::Nvidia => env.push(("LARP_HOST_MAX_WAVE".to_owned(), "32".to_owned())),
        Host::Amd => unset.push("LARP_HOST_MAX_WAVE".to_owned()),
    }
    Invocation {
        program: spec.exe.display().to_string(),
        args,
        env,
        unset,
    }
}

#[derive(Debug, PartialEq)]
pub struct Options {
    pub base: String,
    pub head: String,
    pub paths: Vec<PathBuf>,
    /// Each host profile to compare under, in report order.
    pub hosts: Vec<Host>,
    pub jobs: Option<usize>,
    /// Time the changed programs (and a sample), not only compare what they emit.
    pub time: bool,
    /// Timed runs of the picked programs per revision.
    pub runs: usize,
    /// Worker threads of the runs that time the picked programs.
    pub bench_jobs: usize,
    pub work: Option<PathBuf>,
    pub keep: bool,
    pub base_exe: Option<PathBuf>,
    pub head_exe: Option<PathBuf>,
    /// Tenths of a percent.
    pub fail_if_slower: Option<i64>,
    /// Where full passes are kept (default: the user's cache folder).
    pub cache: Option<PathBuf>,
    pub no_cache: bool,
    /// Unchanged programs timed beside the changed ones.
    pub sample: usize,
    pub seed: u64,
    /// The most changed programs timed.
    pub max_timed: usize,
}

pub const USAGE: &str = "\
usage: translate-ab --base <rev> --head <rev> [options] <shader file or folder>...

Translates the shader files once with each revision and reports which programs translate to
different DXIL (how many bytes more or less), and which no longer translate or newly do. Two
revisions that translate by the same sources and rules (as larp's shader cache keys them) and
build translate-native from the same crates are reported unchanged without building or running
anything. Run it from a larp checkout; both
revisions need tools/translate-ab.

  --base <rev>, --head <rev>  git revisions to compare (branches, tags, hashes)
  --host nvidia|amd|both      nvidia (default) translates as a host with 32-lane waves
                              (LARP_HOST_MAX_WAVE=32); amd with no cap on the lanes; both
                              reports each, one after the other
  --jobs <n>                  worker threads of the full passes (default: all cores)
  --time                      also time the changed programs (up to --max-timed) and a sample
                              of unchanged ones, which measures the noise
  --runs <n>                  with --time: timed runs per revision, alternating (default 3)
  --sample <n>                with --time: unchanged programs timed as the noise (default 20)
  --max-timed <n>             with --time: the most changed programs timed (default 100)
  --seed <n>                  picks the sample (default 1)
  --bench-jobs <n>            with --time: worker threads of the timed runs (default 4)
  --fail-if-slower <pct>      with --time: exit 1 when the timed programs (changed and sample),
                              summed, take more than this longer with head than with base
                              (median of the runs)
  --cache <dir>               keep full passes there, by what decides the translation: the
                              translator's sources (default: the user's cache folder,
                              translate-ab)
  --no-cache                  neither read nor write it
  --work <dir>                where the run makes a folder of its own for worktrees and build
                              output, removed at the end (default: temp dir)
  --keep                      remove nothing; with --work, use <dir> itself, so a later run
                              with both builds incrementally
  --base-exe <path>, --head-exe <path>  use a built translate-native instead of building the
                              revision (the pass of a given executable is not cached)

Exit: 0 done; 1 slower than --fail-if-slower; 125 a revision does not build (git bisect
skips it); 2 any other error.
";

pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        base: String::new(),
        head: String::new(),
        paths: Vec::new(),
        hosts: vec![Host::Nvidia],
        jobs: None,
        time: false,
        runs: 3,
        bench_jobs: 4,
        work: None,
        keep: false,
        base_exe: None,
        head_exe: None,
        fail_if_slower: None,
        cache: None,
        no_cache: false,
        sample: 20,
        seed: 1,
        max_timed: 100,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or(format!("{flag} needs a value"));
        let count = |flag: &str, v: String| match v.parse::<usize>() {
            Ok(n) if n >= 1 => Ok(n),
            _ => Err(format!("{flag} must be a number of at least 1")),
        };
        match a.as_str() {
            "--base" => o.base = value(a)?,
            "--head" => o.head = value(a)?,
            "--time" => o.time = true,
            "--runs" => o.runs = count(a, value(a)?)?,
            "--jobs" => o.jobs = Some(count(a, value(a)?)?),
            "--bench-jobs" => o.bench_jobs = count(a, value(a)?)?,
            "--max-timed" => o.max_timed = count(a, value(a)?)?,
            "--sample" => {
                o.sample = value(a)?
                    .parse()
                    .map_err(|_| format!("{a} must be a number"))?
            }
            "--seed" => {
                o.seed = value(a)?
                    .parse()
                    .map_err(|_| format!("{a} must be a number"))?
            }
            "--host" => {
                o.hosts = match value(a)?.as_str() {
                    "nvidia" => vec![Host::Nvidia],
                    "amd" => vec![Host::Amd],
                    "both" => vec![Host::Nvidia, Host::Amd],
                    _ => return Err("--host must be nvidia, amd or both".to_owned()),
                }
            }
            "--keep" => o.keep = true,
            "--no-cache" => o.no_cache = true,
            "--cache" => o.cache = Some(value(a)?.into()),
            "--work" => o.work = Some(value(a)?.into()),
            "--base-exe" => o.base_exe = Some(value(a)?.into()),
            "--head-exe" => o.head_exe = Some(value(a)?.into()),
            "--fail-if-slower" => o.fail_if_slower = Some(parse_percent(&value(a)?)?),
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            path => o.paths.push(path.into()),
        }
    }
    if o.base.is_empty() {
        return Err("--base is required".to_owned());
    }
    if o.head.is_empty() {
        return Err("--head is required".to_owned());
    }
    if o.paths.is_empty() {
        return Err("no shader files or folders given".to_owned());
    }
    if o.no_cache && o.cache.is_some() {
        return Err("--cache and --no-cache contradict each other".to_owned());
    }
    if o.fail_if_slower.is_some() && !o.time {
        return Err("--fail-if-slower needs --time".to_owned());
    }
    Ok(o)
}

/// `10%` or `2.5%` as tenths of a percent.
pub fn parse_percent(s: &str) -> Result<i64, String> {
    let bad = || format!("{s:?} is no percentage (write 10% or 2.5%)");
    let n = s.strip_suffix('%').unwrap_or(s);
    let (whole, frac) = n.split_once('.').unwrap_or((n, "0"));
    match (whole.parse::<i64>(), frac.parse::<i64>()) {
        (Ok(w), Ok(f)) if w >= 0 && (0..10).contains(&f) && frac.len() == 1 => Ok(w * 10 + f),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> RunSpec {
        RunSpec {
            exe: "/w/translate-native".into(),
            paths: vec!["/g/shaders.bin".into()],
            host: Host::Amd,
            jobs: None,
            only: None,
        }
    }

    fn env(i: &Invocation, k: &str) -> Option<String> {
        i.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
    }

    #[test]
    fn rounds_alternate_which_side_goes_first() {
        use Side::{Base, Head};
        assert_eq!(schedule(3), [Base, Head, Head, Base, Base, Head]);
        assert!(schedule(0).is_empty());
    }

    #[test]
    fn a_plain_run_lists_programs() {
        let i = translate_invocation(&spec());
        assert_eq!(i.program, "/w/translate-native");
        assert_eq!(i.args, ["--list", "/g/shaders.bin"]);
        // No lane cap: the variable is not set, and not inherited either.
        assert_eq!(env(&i, "LARP_HOST_MAX_WAVE"), None);
        assert!(i.unset.contains(&"LARP_HOST_MAX_WAVE".to_owned()));
    }

    #[test]
    fn options_become_flags_and_variables() {
        let mut s = spec();
        s.host = Host::Nvidia;
        s.jobs = Some(4);
        s.only = Some("/o/only.txt".into());
        let i = translate_invocation(&s);
        assert_eq!(
            i.args,
            [
                "--list",
                "--jobs",
                "4",
                "--only",
                "/o/only.txt",
                "/g/shaders.bin"
            ]
        );
        assert_eq!(env(&i, "LARP_HOST_MAX_WAVE").as_deref(), Some("32"));
        assert!(!i.unset.contains(&"LARP_HOST_MAX_WAVE".to_owned()));
    }

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn parses_a_full_command_line() {
        let o = parse_args(&args(
            "--base v1.1.12 --head v1.2.0 --host amd --time --runs 5 --jobs 4 --bench-jobs 2 \
             --fail-if-slower 10% --keep --sample 20 --seed 9 --max-timed 30 --cache /c /s/a /s/b",
        ))
        .unwrap();
        assert_eq!(o.base, "v1.1.12");
        assert_eq!(o.head, "v1.2.0");
        assert_eq!(o.hosts, [Host::Amd]);
        assert!(o.time && o.keep && !o.no_cache);
        assert_eq!((o.runs, o.jobs, o.bench_jobs), (5, Some(4), 2));
        assert_eq!(o.fail_if_slower, Some(100));
        assert_eq!((o.sample, o.seed, o.max_timed), (20, 9, 30));
        assert_eq!(o.cache, Some(PathBuf::from("/c")));
        assert_eq!(o.paths, [PathBuf::from("/s/a"), PathBuf::from("/s/b")]);
    }

    #[test]
    fn the_default_run_only_compares_what_is_emitted() {
        let o = parse_args(&args("--base a --head b /s")).unwrap();
        assert!(!o.time);
        assert_eq!((o.runs, o.hosts, o.jobs), (3, vec![Host::Nvidia], None));
        assert_eq!(
            (o.sample, o.seed, o.max_timed, o.bench_jobs),
            (20, 1, 100, 4)
        );
        assert!(!o.keep && !o.no_cache);
        assert_eq!((o.fail_if_slower, o.cache), (None, None));
    }

    #[test]
    fn both_hosts_are_compared_nvidia_first() {
        let o = parse_args(&args("--base a --head b --host both /s")).unwrap();
        assert_eq!(o.hosts, [Host::Nvidia, Host::Amd]);
    }

    #[test]
    fn bad_command_lines_name_the_problem() {
        let err = |s: &str| parse_args(&args(s)).unwrap_err();
        assert!(err("--base a /s").contains("--head"));
        assert!(err("--head a /s").contains("--base"));
        assert!(err("--base a --head b").contains("shader"));
        assert!(err("--base a --head b --runs 0 /s").contains("--runs"));
        assert!(err("--base a --head b --host default /s").contains("--host"));
        assert!(err("--base a --head b --bogus /s").contains("--bogus"));
        assert!(err("--base a --head b --runs").contains("--runs"));
        assert!(err("--base a --head b --sample x /s").contains("--sample"));
        assert!(err("--base a --head b --cache /c --no-cache /s").contains("contradict"));
        // Timing is asked for, or there is nothing to judge.
        assert!(err("--base a --head b --fail-if-slower 5% /s").contains("--time"));
        assert!(parse_args(&args("--base a --head b --time --fail-if-slower 5% /s")).is_ok());
    }

    #[test]
    fn percentages_are_tenths() {
        assert_eq!(parse_percent("10%"), Ok(100));
        assert_eq!(parse_percent("2.5%"), Ok(25));
        assert_eq!(parse_percent("10"), Ok(100));
        assert!(parse_percent("abc").is_err());
        assert!(parse_percent("-1%").is_err());
    }
}
