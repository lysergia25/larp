//! How a pass of the bench is run: the command line and environment, natively on Windows or under
//! Wine elsewhere.

use std::path::{Path, PathBuf};

use crate::options::{DriverCache, Kind};

/// The bench's test, as larp-gpu's test binary names it.
pub const TEST: &str = "pipeline::make::pipeline_ab_bench::bench";

/// What the bench's copy is called: the game's own name, since a driver can pick settings by the
/// executable's name.
pub const EXE_NAME: &str = "larp.exe";

/// Where the bench runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Platform {
    /// A Windows host: the bench runs as it is, with the system's D3D12.
    Windows,
    /// Any other host: under Wine, with a Proton's vkd3d-proton and DXVK dxgi.
    Wine(Wine),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wine {
    pub wine: String,
    pub wineserver: String,
    /// The run's own prefix.
    pub prefix: PathBuf,
    pub proton: PathBuf,
}

/// The DLLs the bench runs with under Wine, each from the Proton folder, by the name it is
/// copied to beside the bench: vkd3d-proton's D3D12 as the game has it, and DXVK's dxgi, as
/// Proton loads it for the game. Wine's own dxgi reports the adapter's vendor as 0, and larp's
/// code for NVIDIA (`nvidia()` checks) then does not run.
pub fn proton_dlls(proton: &Path) -> [(PathBuf, &'static str); 3] {
    let lib = proton.join("files").join("lib").join("wine");
    let vkd3d = lib.join("vkd3d-proton").join("x86_64-windows");
    let dxvk = lib.join("dxvk").join("x86_64-windows");
    [
        (vkd3d.join("d3d12.dll"), "d3d12.dll"),
        (vkd3d.join("d3d12core.dll"), "d3d12core.dll"),
        (dxvk.join("dxgi.dll"), "dxgi.dll"),
    ]
}

/// The wineserver beside a wine given by path, or the one on the path.
pub fn wineserver_of(wine: &str) -> String {
    let path = Path::new(wine);
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join("wineserver").display().to_string(),
        _ => "wineserver".to_owned(),
    }
}

/// A path as the bench reads it: under Wine through drive `Z:`, which a new prefix maps to `/`.
pub fn bench_path(platform: &Platform, path: &Path) -> String {
    match platform {
        Platform::Windows => path.display().to_string(),
        Platform::Wine(_) => format!("Z:{}", path.display().to_string().replace('/', "\\")),
    }
}

/// A command to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Variables the command must not inherit.
    pub unset: Vec<String>,
    pub dir: PathBuf,
}

#[cfg(test)]
impl Invocation {
    pub fn env(&self, name: &str) -> Option<&str> {
        self.env
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// What one pass runs on.
#[derive(Debug, Clone)]
pub struct PassSpec<'a> {
    /// The folder with the bench (and under Wine its DLLs).
    pub run_dir: &'a Path,
    pub view: &'a Path,
    pub shader_cache: &'a Path,
    pub shader_replace: Option<&'a Path>,
    pub count: usize,
    pub skip: usize,
    pub kind: Kind,
    pub threads: usize,
    pub driver_cache: DriverCache,
    /// With `DriverCache::Private`: its folder.
    pub driver_dir: Option<&'a Path>,
}

/// The variables that keep the driver's own disk cache off, or in a folder of the run's: NVIDIA's
/// (`__GL_SHADER_DISK_CACHE*`) and Mesa's (`MESA_SHADER_CACHE_*`). On Windows a driver's cache
/// is not set by variables, and none is set.
pub fn driver_cache_env(cache: DriverCache, dir: Option<&Path>) -> Vec<(String, String)> {
    let pairs: Vec<(&str, String)> = match (cache, dir) {
        (DriverCache::Off, _) | (DriverCache::Private, None) => vec![
            ("__GL_SHADER_DISK_CACHE", "0".into()),
            ("MESA_SHADER_CACHE_DISABLE", "true".into()),
        ],
        (DriverCache::Private, Some(dir)) => {
            let dir = dir.display().to_string();
            vec![
                ("__GL_SHADER_DISK_CACHE", "1".into()),
                ("__GL_SHADER_DISK_CACHE_PATH", dir.clone()),
                ("__GL_SHADER_DISK_CACHE_SKIP_CLEANUP", "1".into()),
                ("MESA_SHADER_CACHE_DISABLE", "false".into()),
                ("MESA_SHADER_CACHE_DIR", dir),
            ]
        }
    };
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

/// The overrides that make Wine load the DLLs beside the bench, and nothing it would install.
const DLL_OVERRIDES: &str = "mscoree,mshtml=;winemenubuilder.exe=d;d3d12,d3d12core,dxgi=n";

/// The environment Wine runs with, for the bench and for making the prefix: a prefix of the
/// run's own, no display (nothing is drawn; vkd3d-proton then needs `VK_EXT_headless_surface`),
/// and no vkd3d-proton cache of its own.
pub fn wine_env(wine: &Wine) -> (Vec<(String, String)>, Vec<String>) {
    let env = [
        ("WINEPREFIX", wine.prefix.display().to_string()),
        ("WINEDEBUG", "-all".to_owned()),
        ("WINEDLLOVERRIDES", DLL_OVERRIDES.to_owned()),
        // As Proton sets it for the game; with it, DXVK's dxgi reports an NVIDIA GPU's own vendor.
        ("DXVK_ENABLE_NVAPI", "1".to_owned()),
        ("DXVK_LOG_LEVEL", "none".to_owned()),
        ("VKD3D_SHADER_CACHE_PATH", "0".to_owned()),
    ];
    let unset = ["DISPLAY", "WAYLAND_DISPLAY", "VKD3D_CONFIG"];
    (
        env.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        unset.into_iter().map(str::to_owned).collect(),
    )
}

/// One pass of the bench.
pub fn pass_invocation(platform: &Platform, spec: &PassSpec) -> Invocation {
    let exe = spec.run_dir.join(EXE_NAME);
    let test_args = [
        TEST,
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ]
    .map(str::to_owned);
    let path = |p: &Path| bench_path(platform, p);
    let mut env: Vec<(String, String)> = vec![
        ("LARP_PIPELINE_AB_DIR".into(), path(spec.view)),
        ("LARP_PIPELINE_AB_N".into(), spec.count.to_string()),
        ("LARP_PIPELINE_AB_SKIP".into(), spec.skip.to_string()),
        ("LARP_PIPELINE_AB_KIND".into(), spec.kind.name().to_owned()),
        ("LARP_PIPELINE_AB_THREADS".into(), spec.threads.to_string()),
        (
            "LARP_PIPELINE_AB_SHADER_CACHE".into(),
            path(spec.shader_cache),
        ),
        (
            "LARP_SHADER_REPLACE".into(),
            spec.shader_replace.map_or_else(|| "0".to_owned(), path),
        ),
        ("RUST_BACKTRACE".into(), "1".into()),
    ];
    match platform {
        Platform::Windows => Invocation {
            program: exe.display().to_string(),
            args: test_args.to_vec(),
            env,
            unset: Vec::new(),
            dir: spec.run_dir.to_owned(),
        },
        Platform::Wine(wine) => {
            env.extend(driver_cache_env(spec.driver_cache, spec.driver_dir));
            let (wine_env, unset) = wine_env(wine);
            env.extend(wine_env);
            let mut args = vec![path(&exe)];
            args.extend(test_args);
            Invocation {
                program: wine.wine.clone(),
                args,
                env,
                unset,
                dir: spec.run_dir.to_owned(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wine() -> Platform {
        Platform::Wine(Wine {
            wine: "/opt/wine/bin/wine".into(),
            wineserver: "/opt/wine/bin/wineserver".into(),
            prefix: "/w/prefix".into(),
            proton: "/p".into(),
        })
    }

    fn spec<'a>(cache: DriverCache, dir: Option<&'a Path>) -> PassSpec<'a> {
        PassSpec {
            run_dir: Path::new("/w/run-base"),
            view: Path::new("/w/view"),
            shader_cache: Path::new("/w/shaders"),
            shader_replace: None,
            count: 400,
            skip: 0,
            kind: Kind::Both,
            threads: 8,
            driver_cache: cache,
            driver_dir: dir,
        }
    }

    #[test]
    fn under_wine_the_bench_gets_wine_paths_and_protons_dlls() {
        let i = pass_invocation(&wine(), &spec(DriverCache::Off, None));
        assert_eq!(i.program, "/opt/wine/bin/wine");
        assert_eq!(
            i.args,
            [
                r"Z:\w\run-base\larp.exe",
                TEST,
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1"
            ]
        );
        assert_eq!(i.env("LARP_PIPELINE_AB_DIR"), Some(r"Z:\w\view"));
        assert_eq!(
            i.env("LARP_PIPELINE_AB_SHADER_CACHE"),
            Some(r"Z:\w\shaders")
        );
        assert_eq!(i.env("LARP_PIPELINE_AB_KIND"), Some("both"));
        assert_eq!(i.env("LARP_SHADER_REPLACE"), Some("0"));
        assert_eq!(i.env("WINEPREFIX"), Some("/w/prefix"));
        assert_eq!(
            i.env("WINEDLLOVERRIDES")
                .map(|o| o.contains("d3d12,d3d12core,dxgi=n")),
            Some(true)
        );
        assert_eq!(i.env("DXVK_ENABLE_NVAPI"), Some("1"));
        assert_eq!(i.env("__GL_SHADER_DISK_CACHE"), Some("0"));
        assert!(i.unset.contains(&"DISPLAY".to_owned()));
        assert_eq!(i.dir, Path::new("/w/run-base"));
    }

    #[test]
    fn a_private_driver_cache_is_a_linux_path() {
        let dir = Path::new("/w/driver-base-1");
        let i = pass_invocation(&wine(), &spec(DriverCache::Private, Some(dir)));
        assert_eq!(i.env("__GL_SHADER_DISK_CACHE"), Some("1"));
        assert_eq!(
            i.env("__GL_SHADER_DISK_CACHE_PATH"),
            Some("/w/driver-base-1")
        );
        assert_eq!(i.env("__GL_SHADER_DISK_CACHE_SKIP_CLEANUP"), Some("1"));
        assert_eq!(i.env("MESA_SHADER_CACHE_DIR"), Some("/w/driver-base-1"));
    }

    #[test]
    fn replacements_are_a_bench_path() {
        let mut s = spec(DriverCache::Off, None);
        s.shader_replace = Some(Path::new("/r/shader-replace"));
        let i = pass_invocation(&wine(), &s);
        assert_eq!(i.env("LARP_SHADER_REPLACE"), Some(r"Z:\r\shader-replace"));
    }

    #[test]
    fn on_windows_the_bench_runs_as_it_is() {
        let i = pass_invocation(&Platform::Windows, &spec(DriverCache::Off, None));
        assert!(i.program.ends_with(EXE_NAME), "{}", i.program);
        assert_eq!(i.args[0], TEST);
        assert_eq!(i.env("WINEPREFIX"), None);
        assert_eq!(i.env("__GL_SHADER_DISK_CACHE"), None);
        assert!(i.unset.is_empty());
    }

    #[test]
    fn protons_dlls_and_wineserver() {
        let dlls = proton_dlls(Path::new("/p"));
        let at = |i: usize| dlls[i].0.to_str().unwrap().replace('\\', "/");
        assert_eq!(
            at(0),
            "/p/files/lib/wine/vkd3d-proton/x86_64-windows/d3d12.dll"
        );
        assert_eq!(at(2), "/p/files/lib/wine/dxvk/x86_64-windows/dxgi.dll");
        assert_eq!(
            dlls.map(|d| d.1),
            ["d3d12.dll", "d3d12core.dll", "dxgi.dll"]
        );
        assert_eq!(wineserver_of("wine"), "wineserver");
        assert_eq!(
            wineserver_of("/opt/wine/bin/wine").replace('\\', "/"),
            "/opt/wine/bin/wineserver"
        );
    }
}
