//! The command line the tool is given.

use std::path::PathBuf;

/// What the driver's own disk cache may hold across a side's passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverCache {
    /// None: a creation from a blob is fast only if the blob itself spares the driver its compile.
    Off,
    /// An empty folder of the run's own per side and repeat, kept across its passes.
    Private,
}

/// Which listed pipelines a pass makes, as a warm start picks them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Compute,
    Drawn,
    Both,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Compute => "compute",
            Kind::Drawn => "drawn",
            Kind::Both => "both",
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Options {
    pub base: String,
    pub head: String,
    /// The pipelines folder whose lists every run copies.
    pub pipelines: PathBuf,
    /// Replacement shaders for both sides; `None` turns them off.
    pub shader_replace: Option<PathBuf>,
    pub count: usize,
    pub skip: usize,
    pub kind: Kind,
    pub threads: usize,
    /// Passes per side and repeat: the first writes the blobs, the others create from them.
    pub passes: usize,
    pub repeats: usize,
    /// Also: base writes the blobs, head creates from them.
    pub cross: bool,
    pub driver_cache: DriverCache,
    /// Where vkd3d-proton's d3d12 and DXVK's dxgi come from (Wine only).
    pub proton: Option<PathBuf>,
    pub wine: String,
    pub work: Option<PathBuf>,
    pub keep: bool,
    pub target_dir: Option<PathBuf>,
    pub cache: Option<PathBuf>,
    pub no_cache: bool,
    pub base_exe: Option<PathBuf>,
    pub head_exe: Option<PathBuf>,
    /// Exit 1 when a repeat's last pass of head has more creations over 500 ms than this.
    pub fail_if_slow: Option<usize>,
}

pub const USAGE: &str = "\
usage: pipeline-ab --base <rev> --head <rev> --pipelines <dir> [options]

Measures warm starts offline: builds a bench of each revision (larp-gpu's own pipeline creation,
no title) and makes the pipelines a warm start makes, from the lists in a pipelines folder. Per
side and repeat, pass 1 writes the blobs to an empty store of its own and passes 2.. create from
them. Reports per pass how many were loaded with a blob, how many took over 100 and 500 ms, the
median, p90, max, sum and wall time, and the slow ones by their static samplers. Run it from a
larp checkout.

  --base <rev>, --head <rev>  git revisions to compare (the same twice for an A/A noise check)
  --pipelines <dir>           a pipelines folder (created-pipelines.bin and the other lists);
                              its files are copied for every run, its blob folders never read
  --shader-replace <dir>|off  replacement shaders for both sides (default off: the translations)
  -n <count>                  pipelines per pass (default 400)
  --skip <count>              skip that many matching ones first (default 0)
  --kind compute|drawn|both   which listed pipelines (default both, as a warm start)
  --threads <n>               creation threads (default 8)
  --passes <n>                passes per side and repeat, at least 2 (default 2)
  --repeats <n>               runs of each side, alternating (default 3)
  --cross                     also, per repeat: base writes the blobs, head creates from them
  --driver-cache off|private  the driver's own disk cache: off (default), or an empty folder
                              per side and repeat that its passes share
  --proton <dir>              not on Windows: a Proton whose vkd3d-proton d3d12 and DXVK dxgi
                              the bench runs with under Wine (default: $PROTONPATH)
  --wine <program>            the wine to run it with (default wine)
  --cache <dir>               keep built benches there (default: the user's cache folder,
                              pipeline-ab)
  --no-cache                  neither read nor write it
  --target-dir <dir>          cargo's target folder for both builds (default: in the run's folder)
  --work <dir>                where the run makes a folder of its own, removed at the end
                              (default: temp dir)
  --keep                      remove nothing; with --work, use <dir> itself
  --base-exe <path>, --head-exe <path>  use a built bench instead of building the revision
  --fail-if-slow <count>      exit 1 when head's last pass has more creations over 500 ms than
                              this in any repeat

Exit: 0 done; 1 slower than --fail-if-slow; 125 a revision does not build (git bisect skips
it); 130 interrupted; 2 any other error.
";

pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        base: String::new(),
        head: String::new(),
        pipelines: PathBuf::new(),
        shader_replace: None,
        count: 400,
        skip: 0,
        kind: Kind::Both,
        threads: 8,
        passes: 2,
        repeats: 3,
        cross: false,
        driver_cache: DriverCache::Off,
        proton: None,
        wine: "wine".to_owned(),
        work: None,
        keep: false,
        target_dir: None,
        cache: None,
        no_cache: false,
        base_exe: None,
        head_exe: None,
        fail_if_slow: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or(format!("{flag} needs a value"));
        let number = |flag: &str, v: String, least: usize| match v.parse::<usize>() {
            Ok(n) if n >= least => Ok(n),
            _ => Err(format!("{flag} must be a number of at least {least}")),
        };
        match a.as_str() {
            "--base" => o.base = value(a)?,
            "--head" => o.head = value(a)?,
            "--pipelines" => o.pipelines = value(a)?.into(),
            "--shader-replace" => {
                let v = value(a)?;
                o.shader_replace = (v != "off").then(|| v.into());
            }
            "-n" => o.count = number(a, value(a)?, 1)?,
            "--skip" => o.skip = number(a, value(a)?, 0)?,
            "--kind" => {
                o.kind = match value(a)?.as_str() {
                    "compute" => Kind::Compute,
                    "drawn" => Kind::Drawn,
                    "both" => Kind::Both,
                    _ => return Err("--kind must be compute, drawn or both".to_owned()),
                }
            }
            "--threads" => o.threads = number(a, value(a)?, 1)?,
            "--passes" => o.passes = number(a, value(a)?, 2)?,
            "--repeats" => o.repeats = number(a, value(a)?, 1)?,
            "--cross" => o.cross = true,
            "--driver-cache" => {
                o.driver_cache = match value(a)?.as_str() {
                    "off" => DriverCache::Off,
                    "private" => DriverCache::Private,
                    _ => return Err("--driver-cache must be off or private".to_owned()),
                }
            }
            "--proton" => o.proton = Some(value(a)?.into()),
            "--wine" => o.wine = value(a)?,
            "--cache" => o.cache = Some(value(a)?.into()),
            "--no-cache" => o.no_cache = true,
            "--target-dir" => o.target_dir = Some(value(a)?.into()),
            "--work" => o.work = Some(value(a)?.into()),
            "--keep" => o.keep = true,
            "--base-exe" => o.base_exe = Some(value(a)?.into()),
            "--head-exe" => o.head_exe = Some(value(a)?.into()),
            "--fail-if-slow" => o.fail_if_slow = Some(number(a, value(a)?, 0)?),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if o.base.is_empty() {
        return Err("--base is required".to_owned());
    }
    if o.head.is_empty() {
        return Err("--head is required".to_owned());
    }
    if o.pipelines.as_os_str().is_empty() {
        return Err("--pipelines is required".to_owned());
    }
    if o.no_cache && o.cache.is_some() {
        return Err("--cache and --no-cache contradict each other".to_owned());
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_defaults_are_a_warm_start_measured_three_times() {
        let o = parse_args(&args("--base a --head b --pipelines /p")).unwrap();
        assert_eq!((o.base.as_str(), o.head.as_str()), ("a", "b"));
        assert_eq!(o.pipelines, PathBuf::from("/p"));
        assert_eq!(
            (o.count, o.skip, o.kind, o.threads, o.passes, o.repeats),
            (400, 0, Kind::Both, 8, 2, 3)
        );
        assert_eq!(
            (o.driver_cache, o.cross, o.keep),
            (DriverCache::Off, false, false)
        );
        assert_eq!(
            (o.shader_replace, o.proton, o.wine.as_str()),
            (None, None, "wine")
        );
        assert_eq!(o.fail_if_slow, None);
    }

    #[test]
    fn parses_a_full_command_line() {
        let o = parse_args(&args(
            "--base v1 --head v2 --pipelines /p --shader-replace /r -n 50 --skip 7 --kind compute \
             --threads 16 --passes 3 --repeats 5 --cross --driver-cache private --proton /gp \
             --wine /w/wine --cache /c --target-dir /t --work /k --keep --base-exe /b.exe \
             --head-exe /h.exe --fail-if-slow 4",
        ))
        .unwrap();
        assert_eq!(o.shader_replace, Some(PathBuf::from("/r")));
        assert_eq!(
            (o.count, o.skip, o.kind, o.threads),
            (50, 7, Kind::Compute, 16)
        );
        assert_eq!((o.passes, o.repeats, o.cross), (3, 5, true));
        assert_eq!(o.driver_cache, DriverCache::Private);
        assert_eq!(
            (o.proton, o.wine.as_str()),
            (Some(PathBuf::from("/gp")), "/w/wine")
        );
        assert_eq!(
            (o.cache, o.target_dir),
            (Some("/c".into()), Some("/t".into()))
        );
        assert_eq!((o.work, o.keep), (Some("/k".into()), true));
        assert_eq!(
            (o.base_exe, o.head_exe),
            (Some("/b.exe".into()), Some("/h.exe".into()))
        );
        assert_eq!(o.fail_if_slow, Some(4));
    }

    #[test]
    fn replacements_can_be_turned_off_by_name() {
        let o = parse_args(&args(
            "--base a --head b --pipelines /p --shader-replace off",
        ))
        .unwrap();
        assert_eq!(o.shader_replace, None);
    }

    #[test]
    fn bad_command_lines_name_the_problem() {
        let err = |s: &str| parse_args(&args(s)).unwrap_err();
        assert!(err("--head b --pipelines /p").contains("--base"));
        assert!(err("--base a --pipelines /p").contains("--head"));
        assert!(err("--base a --head b").contains("--pipelines"));
        // One pass would only write blobs: nothing created from them to measure.
        assert!(err("--base a --head b --pipelines /p --passes 1").contains("--passes"));
        assert!(err("--base a --head b --pipelines /p --repeats 0").contains("--repeats"));
        assert!(err("--base a --head b --pipelines /p -n x").contains("-n"));
        assert!(err("--base a --head b --pipelines /p --kind all").contains("--kind"));
        assert!(
            err("--base a --head b --pipelines /p --driver-cache on").contains("--driver-cache")
        );
        assert!(err("--base a --head b --pipelines /p --bogus").contains("--bogus"));
        assert!(err("--base a --head b --pipelines /p stray").contains("stray"));
        assert!(err("--base a --head b --pipelines").contains("--pipelines"));
        assert!(
            err("--base a --head b --pipelines /p --cache /c --no-cache").contains("contradict")
        );
    }
}
