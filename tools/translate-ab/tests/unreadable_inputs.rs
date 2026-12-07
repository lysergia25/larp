//! An input `translate-native` cannot read stops the run, naming it: read as empty, it would list
//! no programs, and the A/B would report a file it never read as unchanged.

use std::path::{Path, PathBuf};
use std::process::Output;

/// A new, empty folder for one test.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "translate-native-inputs-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(path: &Path) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_translate-native"))
        .args(["--list", "--jobs", "1"])
        .arg(path)
        .output()
        .unwrap()
}

/// The run failed, without a summary, and said why with `named` in its message.
#[track_caller]
fn assert_stopped_at(out: &Output, named: &Path) {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && !stdout.contains("programs "),
        "{}\nstdout: {stdout}\nstderr: {stderr}",
        out.status
    );
    assert!(
        stderr.contains(&named.display().to_string()),
        "stderr does not name {}: {stderr}",
        named.display()
    );
}

#[test]
fn a_readable_folder_is_listed() {
    let dir = folder("readable");
    std::fs::write(dir.join("shaders.bin"), [0; 16]).unwrap();
    // A link to a folder inside a folder is not followed, and is no error.
    #[cfg(unix)]
    std::os::unix::fs::symlink(&dir, dir.join("up")).unwrap();
    let out = run(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("programs     0 translated of 0"));
}

#[test]
fn a_missing_path_stops_the_run() {
    let dir = folder("missing");
    let gone = dir.join("shaders.bin");
    let out = run(&gone);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_stopped_at(&out, &gone);
}

/// `chmod 000` stops this process reading `path`, unless it is privileged (root).
#[cfg(unix)]
fn lock_out(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let open = if path.is_dir() {
        std::fs::read_dir(path).is_ok()
    } else {
        std::fs::read(path).is_ok()
    };
    if open {
        println!(
            "skipped: {} is readable after chmod 000 (root?)",
            path.display()
        );
    }
    !open
}

#[cfg(unix)]
fn unlock(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn an_unreadable_file_stops_the_run() {
    let dir = folder("file");
    let file = dir.join("shaders.bin");
    std::fs::write(&file, [0; 16]).unwrap();
    if lock_out(&file) {
        let out = run(&dir);
        unlock(&file);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_stopped_at(&out, &file);
    } else {
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_folder_stops_the_run() {
    let dir = folder("subfolder");
    let sub = dir.join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("shaders.bin"), [0; 16]).unwrap();
    if lock_out(&sub) {
        let out = run(&dir);
        unlock(&sub);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_stopped_at(&out, &sub);
    } else {
        unlock(&sub);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_broken_link_in_a_folder_stops_the_run() {
    let dir = folder("link");
    let link = dir.join("shaders.bin");
    std::os::unix::fs::symlink(dir.join("gone.bin"), &link).unwrap();
    let out = run(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_stopped_at(&out, &link);
}
