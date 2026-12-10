//! Environment-variable feature flags for GPU CPU-overhead optimizations.
//! Every optimization defaults to ON; set `<FLAG>=0` or `<FLAG>=off` to
//! disable it for A/B testing without rebuilding.

use std::sync::OnceLock;

#[inline]
pub(crate) fn env_bool(cell: &OnceLock<bool>, var: &str, label: &str) -> bool {
    *cell.get_or_init(|| {
        let on = flag_on(std::env::var_os(var).as_deref());
        tracing::info!(on, "perf: {label} ({var})");
        on
    })
}

/// Whether a flag's value leaves its optimization on: unset, or anything but
/// `0` / `off`. The value is trimmed first: `set LARP_OPT_COPY_BATCH=0 ` in a
/// `.cmd` keeps the space, and the switch must still turn the path off.
fn flag_on(value: Option<&std::ffi::OsStr>) -> bool {
    value
        .and_then(|v| v.to_str())
        .map(str::trim)
        .is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("off"))
}

#[inline]
pub(crate) fn fast_heap_tables() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_FAST_HEAP_TABLES", "fast heap table cache")
}

#[inline]
pub(crate) fn opt_copy_batch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_COPY_BATCH", "copy-upload batching & coalescing")
}

/// Whether a submission sends its copy-queue uploads and signals the copy
/// fence before it records its texture uploads (`LARP_EARLY_UPLOADS`), so
/// that a copy queue of its own can run beside that work. On when unset;
/// otherwise read by the switch words (`larp_core::switch`), so `0` / `off`
/// records the texture uploads first. Decided once per process, with one log
/// line.
pub(crate) fn early_uploads() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = match std::env::var_os(EARLY_UPLOADS) {
            None => true,
            Some(_) => larp_core::switch::on(EARLY_UPLOADS),
        };
        tracing::info!(
            on,
            "perf: copy uploads before texture uploads ({EARLY_UPLOADS}, 0: off)"
        );
        on
    })
}

const EARLY_UPLOADS: &str = "LARP_EARLY_UPLOADS";

#[inline]
pub(crate) fn opt_view_mirror() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_VIEW_MIRROR", "descriptor view mirror fast path")
}

#[inline]
pub(crate) fn opt_list_reuse() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_LIST_REUSE", "command-list reset/recycle fast path")
}

#[inline]
pub(crate) fn opt_release_held() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_RELEASE_HELD",
        "non-blocking release_held + bounded COM reaper",
    )
}

/// Whether to install the title's native fence wait detour on supported builds.
pub fn opt_fence_wait() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(&ON, "LARP_OPT_FENCE_WAIT", "title fence wait")
}

#[inline]
pub(crate) fn opt_skip_untouched_lists() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    env_bool(
        &ON,
        "LARP_OPT_SKIP_UNTOUCHED_LISTS",
        "skip submitting untouched title command lists",
    )
}

#[cfg(test)]
mod tests {
    use super::flag_on;
    use std::ffi::OsStr;

    #[test]
    fn unset_or_other_values_leave_the_optimization_on() {
        assert!(flag_on(None));
        assert!(flag_on(Some(OsStr::new("1"))));
        assert!(flag_on(Some(OsStr::new("on"))));
        assert!(flag_on(Some(OsStr::new(""))));
    }

    /// Set in the process [`early_child`] starts, to what that process
    /// expects the switch to read as: `on` or `off`.
    const EARLY_EXPECT: &str = "LARP_EARLY_UPLOADS_TEST_EXPECT";

    /// Starts this test binary again for this test with `LARP_EARLY_UPLOADS`
    /// set to `value` (`None`: unset); `Err` with what it printed unless its
    /// one test passed.
    fn early_child(value: Option<&str>, expect: &str) -> Result<(), String> {
        let mut command =
            std::process::Command::new(std::env::current_exe().expect("this test binary"));
        command
            .args([
                "--exact",
                "perf_flags::tests::early_uploads_is_on_unless_switched_off",
                "--test-threads=1",
            ])
            .env(EARLY_EXPECT, expect);
        match value {
            Some(v) => command.env(super::EARLY_UPLOADS, v),
            None => command.env_remove(super::EARLY_UPLOADS),
        };
        let out = command.output().expect("the test binary started again");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // One test run: a name that matches none passes with 0.
        if out.status.success() && said.contains("1 passed;") {
            Ok(())
        } else {
            Err(said)
        }
    }

    /// Unset, `1` and `on` keep the early order; `0`, `off`, `false`, `no`
    /// and an empty value record the texture uploads first. Each value in a
    /// process of its own: the switch is decided once per process.
    #[test]
    fn early_uploads_is_on_unless_switched_off() {
        match std::env::var(EARLY_EXPECT).as_deref() {
            Ok("on") => assert!(super::early_uploads()),
            Ok("off") => assert!(!super::early_uploads()),
            Ok(other) => panic!("{EARLY_EXPECT} is {other:?}"),
            Err(_) => {
                early_child(None, "on")
                    .unwrap_or_else(|said| panic!("unset did not read as on:\n{said}"));
                for v in ["1", "on"] {
                    early_child(Some(v), "on")
                        .unwrap_or_else(|said| panic!("{v:?} did not read as on:\n{said}"));
                }
                for v in ["0", "off", "false", "no", ""] {
                    early_child(Some(v), "off")
                        .unwrap_or_else(|said| panic!("{v:?} did not read as off:\n{said}"));
                }
            }
        }
    }

    #[test]
    fn zero_or_off_turn_it_off_even_with_spaces() {
        for v in ["0", "off", "OFF", "Off", "0 ", " 0", "off ", "\t0\r\n"] {
            assert!(
                !flag_on(Some(OsStr::new(v))),
                "{v:?} should turn the flag off"
            );
        }
    }
}
