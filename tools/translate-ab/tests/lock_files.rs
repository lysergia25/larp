//! The tool's own lock file pins the crates it shares with larp at larp's versions, so
//! `translate-native` translates with the dependencies larp ships.

use std::collections::{BTreeMap, BTreeSet};

/// Each package's versions in a `Cargo.lock`.
fn versions(lock: &str) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut out: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for package in lock.split("[[package]]").skip(1) {
        let field = |name: &str| {
            package
                .lines()
                .find_map(|l| l.strip_prefix(name)?.strip_prefix(" = \""))
                .and_then(|v| v.strip_suffix('"'))
        };
        if let (Some(name), Some(version)) = (field("name"), field("version")) {
            out.entry(name).or_default().insert(version);
        }
    }
    out
}

/// The tool's packages whose versions larp's lock file does not have, for packages both list.
fn drift<'a>(tool: &'a str, larp: &'a str) -> Vec<String> {
    let larp = versions(larp);
    versions(tool)
        .into_iter()
        .filter_map(|(name, tool_versions)| {
            let theirs = larp.get(name)?;
            let extra: Vec<_> = tool_versions.difference(theirs).collect();
            (!extra.is_empty()).then(|| format!("{name} {extra:?} (larp: {theirs:?})"))
        })
        .collect()
}

#[test]
fn shared_crates_are_at_larps_versions() {
    let tool = include_str!("../Cargo.lock");
    let larp = include_str!("../../../Cargo.lock");
    // The comparison sees both files (positive control: the path crates are in each).
    assert!(versions(tool).contains_key("larp-shader"));
    assert!(versions(larp).contains_key("larp-shader"));
    assert_eq!(drift(tool, larp), Vec::<String>::new());
}

#[test]
fn a_version_larp_does_not_have_is_drift() {
    let larp = "[[package]]\nname = \"blake3\"\nversion = \"1.8.7\"\n\n[[package]]\nname = \"syn\"\nversion = \"2.0.1\"\n\n[[package]]\nname = \"syn\"\nversion = \"3.0.1\"\n";
    let same = "[[package]]\nname = \"syn\"\nversion = \"3.0.1\"\n\n[[package]]\nname = \"only-here\"\nversion = \"1.0.0\"\n";
    assert!(drift(same, larp).is_empty());
    let newer = "[[package]]\nname = \"blake3\"\nversion = \"1.8.8\"\n";
    assert_eq!(drift(newer, larp).len(), 1);
}
