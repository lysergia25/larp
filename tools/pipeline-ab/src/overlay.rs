//! The bench in a revision's worktree, and what a built bench is keyed by.
//!
//! The bench is a test module of larp-gpu, not a program of this tool: it needs `pipeline::make`'s
//! private items (`Pending` with its shaders and `made` cell, `computes`, `left_out`) and
//! crate-private ones (`created::read_listed`, `created::drawn`, `HostPipeline::new`, the blob
//! counters and writer, `host::host`). larp has no public API for "make these listed pipelines
//! as a warm start does and say what each took", so the tool adds one file to the worktree and
//! declares it in `make.rs`.

use std::path::Path;

use translate_ab::store::fnv1a;

/// The bench's source, as the worktree gets it.
pub const BENCH: &str = include_str!("../bench/pipeline_ab_bench.rs");

/// Where the bench goes in a worktree, and the file that declares it.
pub const BENCH_FILE: &str = "crates/larp-gpu/src/pipeline/pipeline_ab_bench.rs";
pub const MAKE_RS: &str = "crates/larp-gpu/src/pipeline/make.rs";

/// What `make.rs` gets: a test module at the bench's file (beside `make.rs`).
pub const DECLARATION: &str = "\n// pipeline-ab's bench (tools/pipeline-ab), added to its worktree only.\n\
     #[cfg(test)]\n#[path = \"pipeline_ab_bench.rs\"]\nmod pipeline_ab_bench;\n";

/// What the bench uses that a revision must have, by file: older revisions read their lists
/// another way, and the bench does not build there.
const NEEDS: [(&str, &str); 4] = [
    (MAKE_RS, "pub(crate) struct Pending {"),
    (MAKE_RS, "fn left_out(shaders: &[Arc<Shader>])"),
    (
        "crates/larp-gpu/src/pipeline/created.rs",
        "pub(crate) fn read_listed(",
    ),
    (
        "crates/larp-gpu/src/pipeline/blobs.rs",
        "pub(crate) fn queued_writes()",
    ),
];

/// What a revision lacks of what the bench uses, from its files.
pub fn missing(read: impl Fn(&str) -> Option<String>) -> Vec<String> {
    NEEDS
        .iter()
        .filter(|(file, text)| !read(file).is_some_and(|f| f.contains(text)))
        .map(|(file, text)| format!("`{text}` in {file}"))
        .collect()
}

/// Adds the bench to a worktree whose files are the revision's.
pub fn apply(worktree: &Path) -> std::io::Result<()> {
    std::fs::write(worktree.join(BENCH_FILE), BENCH)?;
    let make = worktree.join(MAKE_RS);
    let mut text = std::fs::read_to_string(&make)?;
    text.push_str(DECLARATION);
    std::fs::write(make, text)
}

/// What a revision's bench is built from, by git's ids: every crate (larp-gpu and what it
/// depends on), the workspace's manifest and lock file, the toolchain and cargo's settings.
pub const BUILD_INPUTS: [&str; 5] = [
    "crates",
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    ".cargo/config.toml",
];

/// The text a built bench is kept by: the build inputs' ids (`id` gives git's id of a path in
/// the revision, `None` when it has none), the bench's own source, the build's command line and
/// the variables that change what cargo builds.
pub fn bench_key(
    id: impl Fn(&str) -> Option<String>,
    build_args: &[&str],
    env: &[(String, String)],
) -> String {
    let mut text = format!(
        "pipeline-ab bench 1\nbench {:016x}\nbuild {}\n",
        fnv1a(BENCH.as_bytes()),
        build_args.join(" ")
    );
    for path in BUILD_INPUTS {
        text.push_str(&format!(
            "{path} {}\n",
            id(path).unwrap_or_else(|| "none".to_owned())
        ));
    }
    for (k, v) in env {
        text.push_str(&format!("env {k}={v}\n"));
    }
    text
}

/// The variables of this process that change what cargo builds: `RUSTFLAGS` and the other
/// `CARGO_*` build settings, sorted (not where it builds, `CARGO_TARGET_DIR`, or cargo's home).
pub fn build_env(vars: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vars
        .filter(|(k, _)| {
            k == "RUSTFLAGS"
                || k == "CARGO_ENCODED_RUSTFLAGS"
                || k.starts_with("CARGO_PROFILE_")
                || k.starts_with("CARGO_BUILD_")
                || (k.starts_with("CARGO_TARGET_") && k != "CARGO_TARGET_DIR")
        })
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bench_is_declared_beside_make_rs() {
        let dir = std::env::temp_dir().join(format!("pipeline-ab-overlay-{}", std::process::id()));
        let pipeline = dir.join("crates/larp-gpu/src/pipeline");
        std::fs::create_dir_all(&pipeline).unwrap();
        std::fs::write(pipeline.join("make.rs"), "fn make() {}\n").unwrap();
        let applied = apply(&dir);
        let make = std::fs::read_to_string(pipeline.join("make.rs"));
        let bench = std::fs::read_to_string(pipeline.join("pipeline_ab_bench.rs"));
        std::fs::remove_dir_all(&dir).unwrap();
        applied.unwrap();
        let make = make.unwrap();
        assert!(make.starts_with("fn make() {}\n"), "{make}");
        assert!(make.ends_with(
            "#[cfg(test)]\n#[path = \"pipeline_ab_bench.rs\"]\nmod pipeline_ab_bench;\n"
        ));
        assert_eq!(bench.unwrap(), BENCH);
        // The test's name follows from where it is declared.
        assert!(crate::runner::TEST.starts_with("pipeline::make::pipeline_ab_bench::"));
        assert!(BENCH.contains("fn bench()"));
    }

    #[test]
    fn a_revision_without_what_the_bench_uses_is_named() {
        let all = |file: &str| -> Option<String> {
            Some(
                NEEDS
                    .iter()
                    .filter(|(f, _)| *f == file)
                    .map(|(_, t)| *t)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        };
        assert!(missing(all).is_empty());
        let old = |file: &str| (!file.ends_with("created.rs")).then(|| all(file)).flatten();
        let lacks = missing(old);
        assert_eq!(lacks.len(), 1);
        assert!(lacks[0].contains("read_listed"), "{lacks:?}");
    }

    #[test]
    fn the_key_changes_with_every_build_input() {
        let ids = |changed: Option<&'static str>| {
            move |path: &str| -> Option<String> {
                if path == "rust-toolchain.toml" && changed != Some(path) {
                    return None;
                }
                Some(format!("{path}-{}", u8::from(changed == Some(path))))
            }
        };
        let args = ["test", "--release"];
        let base = bench_key(ids(None), &args, &[]);
        for path in BUILD_INPUTS {
            assert_ne!(base, bench_key(ids(Some(path)), &args, &[]), "{path}");
        }
        assert_ne!(base, bench_key(ids(None), &["test"], &[]));
        let flags = [("RUSTFLAGS".to_owned(), "-Ctarget-cpu=native".to_owned())];
        assert_ne!(base, bench_key(ids(None), &args, &flags));
        assert_eq!(base, bench_key(ids(None), &args, &[]));
        assert!(base.contains("rust-toolchain.toml none\n"), "{base}");
    }

    #[test]
    fn only_build_settings_are_in_the_key() {
        let vars = [
            ("RUSTFLAGS", "-g"),
            ("CARGO_TARGET_DIR", "/t"),
            ("CARGO_PROFILE_RELEASE_LTO", "off"),
            ("CARGO_HOME", "/h"),
            ("HOME", "/home/x"),
            ("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", "lld"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()));
        let names: Vec<String> = build_env(vars.into_iter())
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(
            names,
            [
                "CARGO_PROFILE_RELEASE_LTO",
                "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER",
                "RUSTFLAGS"
            ]
        );
    }
}
