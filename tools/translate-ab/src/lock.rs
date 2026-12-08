//! A tool's own lock file pins the crates it shares with larp at larp's versions: what a test
//! of each tool checks.

use std::collections::{BTreeMap, BTreeSet};

/// Each package's versions in a `Cargo.lock`.
pub fn versions(lock: &str) -> BTreeMap<&str, BTreeSet<&str>> {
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
pub fn drift<'a>(tool: &'a str, larp: &'a str) -> Vec<String> {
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
