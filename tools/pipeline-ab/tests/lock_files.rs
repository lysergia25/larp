//! The tool's own lock file keeps larp's versions of any crate both list (translate-ab's check).

use translate_ab::lock::{drift, versions};

#[test]
fn shared_crates_are_at_larps_versions() {
    let tool = include_str!("../Cargo.lock");
    let larp = include_str!("../../../Cargo.lock");
    // The comparison reads both files (positive control).
    assert!(versions(tool).contains_key("translate-ab"));
    assert!(versions(larp).contains_key("larp-gpu"));
    assert_eq!(drift(tool, larp), Vec::<String>::new());
}
