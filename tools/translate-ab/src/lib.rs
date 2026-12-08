//! What translate-ab shares with the other A/B tools in `tools/` (`tools/pipeline-ab`): running
//! children that a stop ends cleanly, a run's own folder and worktrees, a cache of files by key,
//! and the check that a tool's lock file keeps larp's versions. The translation A/B itself is the
//! `translate-ab` program (`src/main.rs`).
//!
//! The library needs none of translate-ab's dependencies: a tool that uses it depends on
//! `translate-ab` with `default-features = false`, which builds neither program nor the crates
//! they translate with.

pub mod lock;
pub mod process;
pub mod store;
pub mod work;
