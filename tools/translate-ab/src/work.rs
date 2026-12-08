//! A run's own folder and worktrees, and the revisions it compares.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use crate::process::{ERROR, Failure, fail, git};

/// A revision: how the report names it, and its commit.
pub struct Revision {
    pub label: String,
    pub hash: String,
}

pub fn resolve(which: &str, rev: &str, repo: &Path) -> Result<Revision, Failure> {
    let hash = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .or_else(|_| {
        fail(
            format!("{which} revision {rev:?} is not a commit here"),
            ERROR,
        )
    })?;
    let short = &hash[..hash.len().min(10)];
    let label = if rev.starts_with(short) {
        rev.to_owned()
    } else {
        format!("{rev} ({short})")
    };
    Ok(Revision { label, hash })
}

/// Removes what a session made, unless asked to keep it.
pub struct Cleanup {
    pub repo: PathBuf,
    /// The session's own folder (`work_dir`): removed whole.
    pub work: PathBuf,
    pub worktrees: Vec<PathBuf>,
    pub keep: bool,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        for wt in &self.worktrees {
            let _ = Command::new("git")
                .arg("-C")
                .arg(&self.repo)
                .args(["worktree", "remove", "--force"])
                .arg(wt)
                .output();
        }
        let _ = std::fs::remove_dir_all(&self.work);
    }
}

/// The folder a session puts its worktrees, builds and files in. With `--keep` and `--work`,
/// the given folder itself, so the next such run builds incrementally (nothing is removed).
/// Otherwise a new folder of this session's own in it (`<tool>-<pid>-<nanoseconds>`) (or in the temp folder), which the
/// cleanup removes whole: what else is in the work folder is never touched.
pub fn work_dir(tool: &str, given: Option<&Path>, keep: bool) -> std::io::Result<PathBuf> {
    let dir = match given {
        Some(work) if keep => {
            std::fs::create_dir_all(work)?;
            work.to_owned()
        }
        _ => {
            let parent = given.map_or_else(std::env::temp_dir, Path::to_owned);
            std::fs::create_dir_all(&parent)?;
            let nanos = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = parent.join(format!("{tool}-{}-{nanos}", std::process::id()));
            // Fails if it is there: the folder is this session's alone.
            std::fs::create_dir(&dir)?;
            dir
        }
    };
    Ok(dir.canonicalize().unwrap_or(dir))
}

/// Puts `worktree` at commit `hash`: checks it out there if it exists (`force`: over changes a
/// tool made to it), else adds it to `repo`; `cleanup` removes it at the end.
pub fn worktree(
    repo: &Path,
    worktree: &Path,
    hash: &str,
    force: bool,
    cleanup: &mut Cleanup,
) -> Result<(), Failure> {
    if worktree.exists() {
        let mut args = vec!["checkout", "-q"];
        if force {
            args.push("--force");
        }
        args.extend(["--detach", hash]);
        git(worktree, &args)?;
    } else {
        git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &worktree.display().to_string(),
                hash,
            ],
        )?;
    }
    cleanup.worktrees.push(worktree.to_owned());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_leaves_what_was_in_the_work_folder() {
        let parent = std::env::temp_dir().join(format!("translate-ab-own-{}", std::process::id()));
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::write(parent.join("base-user.txt"), "mine").unwrap();
        let dir = work_dir("translate-ab", Some(&parent), false).unwrap();
        std::fs::write(dir.join("base-translate-native"), "ours").unwrap();
        std::fs::create_dir_all(dir.join("target-base").join("release")).unwrap();
        drop(Cleanup {
            repo: dir.clone(),
            work: dir.clone(),
            worktrees: Vec::new(),
            keep: false,
        });
        let user = parent.join("base-user.txt").exists();
        let ours = dir.join("base-translate-native").exists() || dir.join("target-base").exists();
        let _ = std::fs::remove_dir_all(&parent);
        // What this run made is gone (positive control: cleanup ran).
        assert!(!ours);
        assert!(user, "the user's base-user.txt was removed");
    }

    #[test]
    fn each_session_has_a_folder_of_its_own_unless_kept() {
        let parent = std::env::temp_dir().join(format!("translate-ab-dirs-{}", std::process::id()));
        let a = work_dir("translate-ab", Some(&parent), false).unwrap();
        let b = work_dir("translate-ab", Some(&parent), false).unwrap();
        let kept = work_dir("translate-ab", Some(&parent), true).unwrap();
        let parent = parent.canonicalize().unwrap();
        std::fs::remove_dir_all(&parent).unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(&parent) && a != parent, "{}", a.display());
        assert!(
            a.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("translate-ab-"),
            "{}",
            a.display()
        );
        assert_eq!(kept, parent);
    }
}
