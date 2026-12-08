//! The tool's own lock file pins the crates it shares with larp at larp's versions, so
//! `translate-native` translates with the dependencies larp ships.

use translate_ab::lock::{drift, versions};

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
    let package = |name: &str, version: &str| {
        format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n\n")
    };
    let larp = package("blake3", "1.8.7") + &package("syn", "2.0.1") + &package("syn", "3.0.1");
    let same = package("syn", "3.0.1") + &package("only-here", "1.0.0");
    assert!(drift(&same, &larp).is_empty());
    let newer = package("blake3", "1.8.8");
    assert_eq!(drift(&newer, &larp).len(), 1);
}
