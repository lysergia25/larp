//! Running children so that a stop (Ctrl-C, `kill`) ends them and the tool cleanly: the
//! interruption handling, and the failure every step returns.

use std::fmt::Display;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::Duration;

/// A reason to stop, and the exit status for it.
pub struct Failure {
    pub message: String,
    pub code: i32,
}

pub fn fail<T>(message: impl Display, code: i32) -> Result<T, Failure> {
    Err(Failure {
        message: message.to_string(),
        code,
    })
}

/// Exit status for a revision that does not build, which `git bisect run` reads as "skip".
pub const BUILD_FAILED: i32 = 125;
pub const ERROR: i32 = 2;
/// What a shell reports for a run stopped by Ctrl-C.
pub const INTERRUPTED: i32 = 130;

/// Stopping on SIGINT, SIGTERM and SIGHUP without leaving worktrees and children behind: the
/// handler only says so, and the tool looks at it between steps and while it waits for a child.
/// A second signal does not wait: it kills the running child's group and exits at once (leaving
/// the worktrees to `git worktree prune`).
pub mod interrupt {
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    static REQUESTED: AtomicBool = AtomicBool::new(false);
    /// The process group of the child running now, 0 for none.
    static CHILD_GROUP: AtomicI32 = AtomicI32::new(0);

    pub fn requested() -> bool {
        REQUESTED.load(Ordering::SeqCst)
    }

    /// Sets or clears the stop, as a signal would (for tests).
    pub fn set(on: bool) {
        REQUESTED.store(on, Ordering::SeqCst);
    }

    #[cfg(unix)]
    mod sys {
        unsafe extern "C" {
            pub fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
            pub fn kill(pid: i32, sig: i32) -> i32;
            pub fn _exit(status: i32) -> !;
        }
    }

    #[cfg(unix)]
    extern "C" fn on_signal(_: i32) {
        if REQUESTED.swap(true, Ordering::SeqCst) {
            let group = CHILD_GROUP.load(Ordering::SeqCst);
            // SAFETY: kill and _exit are async-signal-safe; the group is one this tool made.
            unsafe {
                if group > 0 {
                    sys::kill(-group, 9);
                }
                sys::_exit(super::INTERRUPTED)
            }
        }
    }

    #[cfg(unix)]
    pub fn install() {
        for signum in [1, 2, 15] {
            // SAFETY: the handler only touches atomics and makes async-signal-safe calls.
            unsafe { sys::signal(signum, on_signal) };
        }
    }

    #[cfg(not(unix))]
    pub fn install() {}

    /// `child` is the one a second signal kills, until `forget`.
    pub fn watch(child: &Child) {
        CHILD_GROUP.store(child.id() as i32, Ordering::SeqCst);
    }

    pub fn forget() {
        CHILD_GROUP.store(0, Ordering::SeqCst);
    }

    /// Children run in a process group of their own (so Ctrl-C reaches this tool alone, which
    /// then ends them): kill the whole group, build tools and all.
    pub fn terminate(child: &mut Child) {
        #[cfg(unix)]
        {
            // SAFETY: plain system call on the group this tool made.
            unsafe { sys::kill(-(child.id() as i32), 9) };
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Stops between steps once the tool is told to.
pub fn checkpoint() -> Result<(), Failure> {
    if interrupt::requested() {
        return fail("interrupted", INTERRUPTED);
    }
    Ok(())
}

pub fn spawn(cmd: &mut Command) -> std::io::Result<Child> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(cmd, 0);
    let child = cmd.spawn()?;
    interrupt::watch(&child);
    Ok(child)
}

/// Waits for `child`, ending it (and returning the interruption) when this tool is told to stop.
pub fn wait(child: &mut Child) -> Result<ExitStatus, Failure> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                interrupt::forget();
                return Ok(status);
            }
            Ok(None) => {}
            Err(e) => return fail(format!("waiting for a command: {e}"), ERROR),
        }
        if interrupt::requested() {
            interrupt::terminate(child);
            interrupt::forget();
            return fail("interrupted", INTERRUPTED);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String, Failure> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .or_else(|e| fail(format!("cannot run git: {e}"), ERROR))?;
    if !out.status.success() {
        return fail(
            format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
            ERROR,
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Reads a child's output on a thread of its own, so a full pipe never stops the child.
pub fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_is_noticed_between_steps() {
        assert!(checkpoint().is_ok());
        interrupt::set(true);
        let stopped = checkpoint();
        interrupt::set(false);
        assert_eq!(stopped.err().map(|f| f.code), Some(INTERRUPTED));
    }
}
