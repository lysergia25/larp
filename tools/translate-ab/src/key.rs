//! What decides how a revision translates: the key larp's own shader cache goes by, computed
//! from the revision's files without building it.
//!
//! `larp-gpu`'s `shader_cache::build` keeps a translation on disk by the BLAKE3 of
//! `larp_shader::sources()`, of `shader_cache.rs` and of the package version (and of settings a
//! run makes, which the tool's cache key takes from the run). The rules by hash
//! (`emit/by_hash/*.rs`, `emit/sites/table.rs`) are not among those sources: larp keys each
//! program by the rules that apply to it. A pass lists every program, so its key takes them all.
//! Two revisions with this key equal translate every program the same way, by larp's contract
//! with its own cache.
//!
//! `translate-native` also links crates outside the translator (`larp-game` finds and unpacks the
//! containers): `build_key` covers what it is built from, and two revisions are only taken as the
//! same when both keys are equal.

use std::collections::BTreeSet;

const SHADER_SRC: &str = "crates/larp-shader/src";
const CACHE_FILE: &str = "crates/larp-gpu/src/shader_cache.rs";
const WORKSPACE: &str = "Cargo.toml";
const RULES_DIR: &str = "crates/larp-shader/src/emit/by_hash";
const RULES_TABLE: &str = "crates/larp-shader/src/emit/sites/table.rs";

/// The files of one revision.
pub trait Tree {
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    /// Every file under `dir`, by path from the root.
    fn list(&self, dir: &str) -> Vec<String>;
    /// What tells the file or folder at `path` apart from other contents of it (git's object
    /// id); `None` when the revision has nothing there.
    fn id(&self, path: &str) -> Option<String>;
}

/// The files `larp_shader::sources()` includes, from the text of `lib.rs`: the paths of the
/// `include_str!` calls in that function, relative to the file.
pub fn included(lib_rs: &str) -> Option<Vec<String>> {
    let start = lib_rs.find("pub fn sources()")?;
    let body = &lib_rs[start..];
    let end = body.find("\n}")?;
    let mut paths = Vec::new();
    let mut rest = &body[..end];
    while let Some(at) = rest.find("include_str!(\"") {
        rest = &rest[at + "include_str!(\"".len()..];
        let close = rest.find('"')?;
        paths.push(rest[..close].to_owned());
        rest = &rest[close..];
    }
    (!paths.is_empty()).then_some(paths)
}

/// The workspace's package version, which the cache key includes.
fn version(workspace_toml: &str) -> Option<String> {
    let section = &workspace_toml[workspace_toml.find("[workspace.package]")?..];
    let line = section
        .lines()
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .find(|l| l.trim_start().starts_with("version"))?;
    Some(line.split('"').nth(1)?.to_owned())
}

/// Two FNV-1a runs with different bases: 128 bits to tell files apart (not a defence against
/// anyone trying to collide them).
struct Digest(u64, u64);

impl Digest {
    fn new() -> Digest {
        Digest(0xcbf2_9ce4_8422_2325, 0x8422_2325_cbf2_9ce4)
    }

    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            self.1 = (self.1 ^ u64::from(b.rotate_left(3))).wrapping_mul(0x0000_0100_0000_01b3)
                ^ (self.1 >> 29);
        }
    }

    /// A piece of the input, with its length, so where one ends is part of the key.
    fn piece(&mut self, bytes: &[u8]) {
        self.bytes(&(bytes.len() as u64).to_le_bytes());
        self.bytes(bytes);
    }

    fn hex(&self) -> String {
        format!("{:016x}{:016x}", self.0, self.1)
    }
}

/// The key of the revision's translation; `None` when its files are not those this key knows
/// (a revision before `larp_shader::sources`).
pub fn translation_key(tree: &dyn Tree) -> Option<String> {
    let lib = String::from_utf8(tree.read(&format!("{SHADER_SRC}/lib.rs"))?).ok()?;
    let mut digest = Digest::new();
    for rel in included(&lib)? {
        let path = normalize(&format!("{SHADER_SRC}/{rel}"));
        digest.piece(path.as_bytes());
        digest.piece(&tree.read(&path)?);
    }
    let rules: BTreeSet<String> = tree
        .list(RULES_DIR)
        .into_iter()
        .chain([RULES_TABLE.to_owned()])
        .collect();
    for path in rules.iter().map(String::as_str).chain([CACHE_FILE]) {
        digest.piece(path.as_bytes());
        digest.piece(&tree.read(path)?);
    }
    let workspace = String::from_utf8(tree.read(WORKSPACE)?).ok()?;
    digest.piece(version(&workspace)?.as_bytes());
    Some(digest.hex())
}

/// `a/b/../c` as `a/c`: the paths `include_str!` gives are relative to their file.
fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

const ENGINE_SOURCE: &str = "tools/translate-ab/src/bin/translate-native.rs";

/// What `translate-native` is built from besides the translator's sources, which
/// `translation_key` covers: the crates it links (SGD5 unpacking and finding containers are
/// `larp-game`'s), its own workspace with its lock file, the toolchain and the root manifest the
/// crates inherit from.
pub const BUILD_INPUTS: [&str; 8] = [
    "crates/larp-game",
    "crates/larp-core",
    "crates/larp-formats",
    "crates/larp-tracy",
    "crates/larp-shader/Cargo.toml",
    "tools/translate-ab",
    "rust-toolchain.toml",
    "Cargo.toml",
];

/// The key of what the revision's `translate-native` is built from, by `BUILD_INPUTS`.
pub fn build_key(tree: &dyn Tree) -> String {
    let mut digest = Digest::new();
    for path in BUILD_INPUTS {
        digest.piece(path.as_bytes());
        digest.piece(tree.id(path).unwrap_or_default().as_bytes());
    }
    digest.hex()
}

/// What a pass is made with: the revision's `translate-native` source and `build_key`; `None`
/// without the source.
pub fn engine_digest(tree: &dyn Tree) -> Option<String> {
    let mut digest = Digest::new();
    digest.piece(&tree.read(ENGINE_SOURCE)?);
    digest.piece(build_key(tree).as_bytes());
    Some(digest.hex())
}

/// What decides a revision's passes before they run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keys {
    /// `translation_key`, or the commit where there is none (`key_or_commit`).
    pub translation: String,
    /// `build_key`.
    pub build: String,
}

/// What two revisions' keys say about running.
#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// The same translation key and the same build: nothing to build or translate.
    Unchanged(String),
    Compare,
}

pub fn decide(base: &Keys, head: &Keys) -> Decision {
    if base == head {
        Decision::Unchanged(base.translation.clone())
    } else {
        Decision::Compare
    }
}

/// What a revision is keyed by: its translation key, or its commit where there is none.
pub fn key_or_commit(key: Option<String>, commit: &str) -> String {
    key.unwrap_or_else(|| format!("commit {commit}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[derive(Clone)]
    struct Fake(BTreeMap<String, Vec<u8>>);

    impl Tree for Fake {
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            self.0.get(path).cloned()
        }
        fn list(&self, dir: &str) -> Vec<String> {
            self.0
                .keys()
                .filter(|k| k.starts_with(&format!("{dir}/")))
                .cloned()
                .collect()
        }
        fn id(&self, path: &str) -> Option<String> {
            let mut digest = Digest::new();
            let mut any = false;
            for (p, bytes) in &self.0 {
                if p == path || p.starts_with(&format!("{path}/")) {
                    digest.piece(p.as_bytes());
                    digest.piece(bytes);
                    any = true;
                }
            }
            any.then(|| digest.hex())
        }
    }

    impl Fake {
        fn with(&self, path: &str, text: &str) -> Fake {
            let mut f = self.clone();
            f.0.insert(path.to_owned(), text.as_bytes().to_vec());
            f
        }
    }

    const LIB: &str = "pub mod x;\n\
        /// docs\n\
        pub fn sources() -> &'static [&'static str] {\n    &[\n\
        include_str!(\"ir.rs\"),\n        include_str!(\"emit/mod.rs\"),\n    ]\n}\n\
        pub const SWITCHES: &[&str] = &[include_str!(\"never.rs\")];\n";

    fn tree() -> Fake {
        let mut f = Fake(BTreeMap::new());
        for (p, t) in [
            ("crates/larp-shader/src/lib.rs", LIB),
            ("crates/larp-shader/src/ir.rs", "ir"),
            ("crates/larp-shader/src/emit/mod.rs", "emit"),
            ("crates/larp-shader/src/emit/by_hash/whole.rs", "rules"),
            ("crates/larp-shader/src/emit/sites/table.rs", "table"),
            ("crates/larp-shader/src/ir/tests.rs", "tests"),
            ("crates/larp-gpu/src/shader_cache.rs", "cache"),
            (
                "Cargo.toml",
                "[workspace]\nmembers = []\n\n[workspace.package]\nversion = \"0.1.0\"\nedition = \"2024\"\n",
            ),
            ("apps/larp/src/main.rs", "main"),
            ("docs/a.md", "doc"),
        ] {
            f.0.insert(p.to_owned(), t.as_bytes().to_vec());
        }
        f
    }

    #[test]
    fn the_included_files_are_the_ones_sources_names() {
        assert_eq!(included(LIB).unwrap(), ["ir.rs", "emit/mod.rs"]);
        assert_eq!(included("pub fn other() {}"), None);
        assert_eq!(included("pub fn sources() -> X {\n}\n"), None);
    }

    #[test]
    fn the_parser_finds_every_file_larp_shader_includes() {
        let lib = include_str!("../../../crates/larp-shader/src/lib.rs");
        assert_eq!(
            included(lib).map(|files| files.len()),
            Some(larp_shader::sources().len())
        );
    }

    #[test]
    fn the_version_is_the_workspace_packages() {
        assert_eq!(
            version("[workspace.dependencies]\nversion = \"9\"\n[workspace.package]\nversion = \"1.2.3\"\n[other]\nversion = \"4\"\n").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(version("[workspace]\n"), None);
        assert_eq!(
            version("[workspace.package]\nedition = \"2024\"\n[x]\nversion = \"4\"\n"),
            None
        );
    }

    #[test]
    fn paths_are_taken_relative_to_their_file() {
        assert_eq!(normalize("a/b/../c/./d.rs"), "a/c/d.rs");
    }

    #[test]
    fn files_outside_the_translator_do_not_change_the_key() {
        let base = translation_key(&tree()).unwrap();
        assert_eq!(base.len(), 32);
        // The same key from a revision that differs in the app, the docs, the shader crate's
        // tests and a new file nothing includes (positive control below).
        let other = tree()
            .with("apps/larp/src/main.rs", "changed")
            .with("docs/a.md", "changed")
            .with("docs/new.md", "new")
            .with("crates/larp-shader/src/ir/tests.rs", "changed")
            .with("crates/larp-shader/src/not_included.rs", "new");
        assert_eq!(translation_key(&other), Some(base));
    }

    #[test]
    fn a_change_to_a_translator_file_changes_the_key() {
        let base = translation_key(&tree()).unwrap();
        for (path, text) in [
            ("crates/larp-shader/src/ir.rs", "ir changed"),
            ("crates/larp-shader/src/emit/mod.rs", "emit changed"),
            (
                "crates/larp-shader/src/emit/by_hash/whole.rs",
                "rules changed",
            ),
            ("crates/larp-shader/src/emit/by_hash/new_rules.rs", "added"),
            (
                "crates/larp-shader/src/emit/sites/table.rs",
                "table changed",
            ),
            ("crates/larp-gpu/src/shader_cache.rs", "cache changed"),
            ("Cargo.toml", "[workspace.package]\nversion = \"0.2.0\"\n"),
        ] {
            let key = translation_key(&tree().with(path, text));
            assert!(key.is_some_and(|k| k != base), "{path}");
        }
    }

    #[test]
    fn where_one_file_ends_is_part_of_the_key() {
        let a = tree()
            .with("crates/larp-shader/src/ir.rs", "ab")
            .with("crates/larp-shader/src/emit/mod.rs", "c");
        let b = tree()
            .with("crates/larp-shader/src/ir.rs", "a")
            .with("crates/larp-shader/src/emit/mod.rs", "bc");
        assert_ne!(translation_key(&a), translation_key(&b));
    }

    #[test]
    fn a_revision_without_what_the_key_reads_has_none() {
        let mut no_lib = tree();
        no_lib.0.remove("crates/larp-shader/src/lib.rs");
        assert_eq!(translation_key(&no_lib), None);
        let mut missing = tree();
        missing.0.remove("crates/larp-shader/src/ir.rs");
        assert_eq!(translation_key(&missing), None);
        let old_lib = tree().with("crates/larp-shader/src/lib.rs", "pub mod x;");
        assert_eq!(translation_key(&old_lib), None);
    }

    /// The cache entry a revision's pass is kept in.
    fn entry(tree: &Fake) -> String {
        let key_text = crate::cache::key_text(&crate::cache::KeyParts {
            translation: translation_key(tree).unwrap(),
            host: "nvidia".into(),
            engine: "e".into(),
            ..Default::default()
        });
        crate::cache::entry_name(&key_text)
    }

    #[test]
    fn revisions_that_translate_alike_share_a_pass_and_others_miss() {
        let base = entry(&tree());
        // Differing only outside the translator: the same entry, though the commits differ.
        let outside = tree()
            .with("apps/larp/src/main.rs", "changed")
            .with("docs/a.md", "changed");
        assert_eq!(entry(&outside), base);
        // A larp-shader source, or a rule by hash: another entry.
        assert_ne!(
            entry(&tree().with("crates/larp-shader/src/ir.rs", "x")),
            base
        );
        assert_ne!(
            entry(&tree().with("crates/larp-shader/src/emit/by_hash/whole.rs", "x")),
            base
        );
    }

    #[test]
    fn the_engine_is_told_by_its_source() {
        let with = tree().with(ENGINE_SOURCE, "fn main() {}");
        let a = engine_digest(&with).unwrap();
        assert_eq!(a, engine_digest(&with.with("docs/x.md", "y")).unwrap());
        assert_ne!(
            a,
            engine_digest(&with.with(ENGINE_SOURCE, "fn main() { 1; }")).unwrap()
        );
        // A revision without the tool has none.
        assert_eq!(engine_digest(&tree()), None);
    }

    fn keys(tree: &Fake) -> Keys {
        Keys {
            translation: translation_key(tree).unwrap(),
            build: build_key(tree),
        }
    }

    #[test]
    fn equal_keys_mean_nothing_to_run() {
        let k = keys(&tree());
        assert_eq!(decide(&k, &k), Decision::Unchanged(k.translation.clone()));
        let other = keys(&tree().with("crates/larp-shader/src/ir.rs", "x"));
        assert_eq!(decide(&k, &other), Decision::Compare);
        // Revisions without a key are told apart by their commits.
        let commit = |c: &str| Keys {
            translation: key_or_commit(None, c),
            build: k.build.clone(),
        };
        assert_eq!(decide(&commit("a1"), &commit("b2")), Decision::Compare);
        assert_eq!(
            decide(&commit("a1"), &commit("a1")),
            Decision::Unchanged("commit a1".into())
        );
    }

    /// Files of what `translate-native` links and is built with, outside the translator.
    const BUILT_FROM: [(&str, &str); 9] = [
        ("crates/larp-game/src/sgd5.rs", "unpacking"),
        ("crates/larp-core/src/lib.rs", "core"),
        ("crates/larp-formats/src/lib.rs", "formats"),
        ("crates/larp-tracy/src/lib.rs", "tracy"),
        ("crates/larp-shader/Cargo.toml", "[package]"),
        ("tools/translate-ab/Cargo.lock", "lock"),
        (
            "tools/translate-ab/src/bin/translate-native.rs",
            "fn main() {}",
        ),
        ("rust-toolchain.toml", "[toolchain]"),
        ("Cargo.toml", "[workspace.package]\nversion = \"0.1.0\"\n"),
    ];

    fn built() -> Fake {
        BUILT_FROM
            .iter()
            .fold(tree(), |t, (p, text)| t.with(p, text))
    }

    #[test]
    fn a_change_to_what_translate_native_is_built_from_changes_the_build_key() {
        let base = build_key(&built());
        let engine = engine_digest(&built()).unwrap();
        for (path, _) in BUILT_FROM {
            let changed = built().with(path, "changed");
            assert_ne!(build_key(&changed), base, "{path}");
            assert_ne!(engine_digest(&changed).unwrap(), engine, "{path}");
        }
        // A new file in a crate it links: another build.
        assert_ne!(
            build_key(&built().with("crates/larp-game/src/new.rs", "new")),
            base
        );
        // The app, the docs and the GPU crate are not built into it (positive control above).
        let outside = built()
            .with("apps/larp/src/main.rs", "changed")
            .with("docs/a.md", "changed")
            .with("crates/larp-gpu/src/lib.rs", "gpu");
        assert_eq!(build_key(&outside), base);
        assert_eq!(engine_digest(&outside).unwrap(), engine);
    }

    #[test]
    fn the_same_translation_built_from_other_crates_is_compared() {
        // A change to `larp-game` alone (how containers are found and unpacked): the translation
        // key is the same, and both sides still run.
        let base = keys(&built());
        let head = keys(&built().with("crates/larp-game/src/sgd5.rs", "changed"));
        assert_eq!(base.translation, head.translation);
        assert_eq!(decide(&base, &head), Decision::Compare);
    }
}
